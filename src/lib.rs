pub mod log;
pub mod shmem;

use crate::shmem::{alloc_slot, release_slot, StallTracker, ThreadHint, GIL};
use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use std::sync::Mutex;

#[pyclass(name = "StallTracker", module = "perpetuo")]
struct PyStallTracker {
    // The Mutex is needed for Sync on free-threaded builds. It protects the
    // Option (so close() can take() exclusively); StallTracker's own methods
    // only touch AtomicU64 so they don't care about the &mut.
    stall_tracker: Mutex<Option<&'static mut StallTracker>>,
}

#[derive(FromPyObject)]
enum ThreadHintArg {
    #[pyo3(transparent, annotation = "str")]
    String(String),
    #[pyo3(transparent, annotation = "int")]
    Int(usize),
}

impl ThreadHintArg {
    fn encode(&self) -> PyResult<ThreadHint> {
        match self {
            ThreadHintArg::String(s) => {
                if s == "gil" {
                    Ok(GIL)
                } else {
                    Err(PyValueError::new_err("must be integer or the string 'gil'"))
                }
            }
            ThreadHintArg::Int(i) => match ThreadHint::from_thread_id(*i) {
                Ok(thread_hint) => Ok(thread_hint),
                Err(rust_err) => Err(PyValueError::new_err(rust_err.to_string())),
            },
        }
    }
}

impl PyStallTracker {
    fn with_tracker<R>(&self, f: impl FnOnce(&StallTracker) -> R) -> PyResult<R> {
        let guard = self.stall_tracker.lock().unwrap();
        match guard.as_deref() {
            Some(t) => Ok(f(t)),
            None => Err(PyRuntimeError::new_err(
                "attempt to use closed StallTracker",
            )),
        }
    }
}

#[pymethods]
impl PyStallTracker {
    #[new]
    fn new(name: &str, thread_hint: ThreadHintArg) -> PyResult<Self> {
        let stall_tracker = match alloc_slot(name, thread_hint.encode()?) {
            Ok(slot) => slot,
            Err(err) => return Err(PyRuntimeError::new_err(err.to_string())),
        };
        Ok(PyStallTracker {
            stall_tracker: Mutex::new(Some(stall_tracker)),
        })
    }

    fn _leak(slf: Py<Self>) {
        std::mem::forget(slf);
    }

    fn go_active(&self) -> PyResult<()> {
        self.with_tracker(|t| {
            if t.is_active() {
                Err(PyRuntimeError::new_err("Already active"))
            } else {
                t.toggle();
                Ok(())
            }
        })?
    }

    fn go_idle(&self) -> PyResult<()> {
        self.with_tracker(|t| {
            if !t.is_active() {
                Err(PyRuntimeError::new_err("Already idle"))
            } else {
                t.toggle();
                Ok(())
            }
        })?
    }

    fn is_active(&self) -> PyResult<bool> {
        self.with_tracker(|t| t.is_active())
    }

    fn counter_address(&self) -> PyResult<usize> {
        self.with_tracker(|t| &t.count as *const _ as usize)
    }

    fn close(&self) -> PyResult<()> {
        if let Some(stall_tracker) = self.stall_tracker.lock().unwrap().take() {
            release_slot(stall_tracker).map_err(|err| PyRuntimeError::new_err(err.to_string()))?;
        }
        Ok(())
    }
}

impl Drop for PyStallTracker {
    fn drop(&mut self) {
        if let Err(err) = self.close() {
            eprintln!("Warning: unraiseable error in perpetuo library: {err}");
        }
    }
}

/// Same as time.sleep, but it holds the GIL. Useful for testing.
#[pyfunction]
fn stall_gil(seconds: f64) {
    std::thread::sleep(std::time::Duration::from_secs_f64(seconds));
}

#[pymodule(gil_used = false)]
fn _perpetuo(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_class::<PyStallTracker>()?;
    m.add_function(wrap_pyfunction!(stall_gil, m)?)?;
    Ok(())
}

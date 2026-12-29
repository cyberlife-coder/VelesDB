use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

type Hook = Arc<dyn Fn() + Send + Sync>;

static INSTALLED: Mutex<Vec<(PathBuf, Hook)>> = Mutex::new(Vec::new());

fn installed() -> MutexGuard<'static, Vec<(PathBuf, Hook)>> {
    INSTALLED.lock().expect("the save window is never poisoned")
}

/// Clears its window when dropped, including on a panic.
pub(crate) struct Installed(PathBuf);

impl Drop for Installed {
    fn drop(&mut self) {
        installed().retain(|(path, _)| *path != self.0);
    }
}

/// Runs `hook` in the window of every save into `path` until the returned
/// guard is dropped. Tests run side by side, each on its own directory.
pub(crate) fn install(path: &Path, hook: impl Fn() + Send + Sync + 'static) -> Installed {
    installed().push((path.to_path_buf(), Arc::new(hook)));
    Installed(path.to_path_buf())
}

/// Runs the hook installed for `path`, if there is one.
pub(crate) fn pause(path: &Path) {
    let hook = installed()
        .iter()
        .find(|(wanted, _)| wanted == path)
        .map(|(_, hook)| Arc::clone(hook));
    if let Some(hook) = hook {
        hook();
    }
}

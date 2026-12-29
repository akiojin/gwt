//! Threads that a list of a process's threads can tell apart. A nameless one
//! that keeps a core busy on somebody's computer says nothing about its work.

use std::thread::{Builder, JoinHandle};

/// [`std::thread::spawn`] with a name, which debuggers and performance tools
/// of the OS show. Linux cuts it after 15 bytes.
pub fn spawn<F, T>(name: &str, run: F) -> JoinHandle<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    Builder::new()
        .name(name.to_owned())
        .spawn(run)
        .expect("failed to spawn thread")
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_thread_carries_its_name() {
        let name = super::spawn("gwt-example", || {
            std::thread::current().name().map(str::to_owned)
        });
        assert_eq!(name.join().unwrap().as_deref(), Some("gwt-example"));
    }
}

//! Keeps the display from sleeping while the user wants it to, also with every
//! window hidden, which Rune's own way does not. macOS's `caffeinate` holds it
//! and lets go by itself when this process is gone, however it went.

use std::process::{Child, Command, Stdio};

#[derive(Default)]
pub struct Awake(Option<Child>);

impl Awake {
    pub fn set(&mut self, on: bool) {
        let held = self.0.as_mut().is_some_and(|holder| matches!(holder.try_wait(), Ok(None)));
        if on == held {
            return;
        }
        self.release();
        if on {
            let mut holder = Command::new("/usr/bin/caffeinate");
            // It needs none of this app's environment, which can hold secrets that `ps` would show.
            holder.env_clear().args(["-d", "-w", &std::process::id().to_string()]);
            match holder.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
                Ok(holder) => self.0 = Some(holder),
                Err(error) => eprintln!("devryan-app: the display may sleep: {error}"),
            }
        }
    }

    fn release(&mut self) {
        if let Some(mut holder) = self.0.take() {
            let _ = holder.kill();
            let _ = holder.wait();
        }
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_holder_while_it_is_on_and_none_after() {
        let mut awake = Awake::default();
        awake.set(false);
        assert!(awake.0.is_none());
        awake.set(true);
        let holder = awake.0.as_ref().unwrap().id();
        awake.set(true);
        assert_eq!(awake.0.as_ref().unwrap().id(), holder);
        // One that ended is replaced.
        awake.0.as_mut().unwrap().kill().unwrap();
        awake.0.as_mut().unwrap().wait().unwrap();
        awake.set(true);
        assert_ne!(awake.0.as_ref().unwrap().id(), holder);
        awake.set(false);
        assert!(awake.0.is_none());
    }
}

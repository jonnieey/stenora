//! Desktop notifications for recoverable session errors.
//!
//! The TUI keeps the session alive when something fails (for example mpv
//! refusing a `.txt` file) and asks this seam to show a system notification.
//! A missing or failing notification backend is best-effort: the caller logs
//! the failure in-app and continues.

use std::fmt;

/// A failure to show a desktop notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotifyError {
    message: String,
}

impl NotifyError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for NotifyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for NotifyError {}

/// The seam the TUI uses to show desktop notifications.
pub trait Notifier: fmt::Debug + Send + Sync {
    fn notify(&self, title: &str, body: &str) -> Result<(), NotifyError>;
}

/// Production notifier backed by notify-rust (Freedesktop, Windows Toast,
/// macOS Notification Center).
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemNotifier;

impl Notifier for SystemNotifier {
    fn notify(&self, title: &str, body: &str) -> Result<(), NotifyError> {
        notify_rust::Notification::new()
            .summary(title)
            .body(body)
            .appname("Stenora")
            .show()
            .map_err(|error| NotifyError::new(format!("desktop notification failed: {error}")))?;
        Ok(())
    }
}

/// A notifier that never shows anything, used by tests and headless sessions.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopNotifier;

impl Notifier for NoopNotifier {
    fn notify(&self, _title: &str, _body: &str) -> Result<(), NotifyError> {
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Mutex;

    use super::*;

    #[derive(Debug, Default)]
    pub struct FakeNotifier {
        pub calls: Mutex<Vec<(String, String)>>,
        pub fail: bool,
    }

    impl Notifier for FakeNotifier {
        fn notify(&self, title: &str, body: &str) -> Result<(), NotifyError> {
            if self.fail {
                return Err(NotifyError::new("no notification server"));
            }
            self.calls
                .lock()
                .expect("mutex")
                .push((title.to_string(), body.to_string()));
            Ok(())
        }
    }

    #[test]
    fn fake_notifier_records_calls_and_can_fail() {
        let notifier = FakeNotifier::default();
        notifier.notify("title", "body").expect("notify");
        assert_eq!(
            notifier.calls.lock().expect("lock").clone(),
            vec![("title".to_string(), "body".to_string())]
        );

        let failing = FakeNotifier {
            fail: true,
            ..FakeNotifier::default()
        };
        assert!(failing.notify("title", "body").is_err());
    }

    #[test]
    fn noop_notifier_never_fails() {
        NoopNotifier.notify("title", "body").expect("noop");
    }
}

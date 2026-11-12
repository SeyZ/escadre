//! The last line of defense for secret values (M4 spec §2.4): every string Escadre prints goes
//! through [`Masker::apply`] with the values resolved so far.

use std::collections::BTreeMap;
use std::io::Write;
use std::sync::{Arc, Mutex, PoisonError};

/// The values resolved so far, shared by the output, plugin stderr and the panic hook.
#[derive(Clone, Default)]
pub struct Masker(Arc<Mutex<BTreeMap<String, String>>>);

impl Masker {
    /// Adds `values` (name to value) to what gets masked.
    pub fn add(&self, values: &BTreeMap<String, String>) {
        // The map is only ever extended or copied, so a poisoned lock still holds a whole one.
        let mut known = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        known.extend(values.iter().map(|(k, v)| (k.clone(), v.clone())));
    }

    /// `text` with every known value written `${NAME}`. The lock is held only to copy the map,
    /// so nothing that can panic runs under it and the panic hook never waits on its own thread.
    pub fn apply(&self, text: &str) -> String {
        let values = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        escadre_provider::mask(text, &values)
    }
}

/// Replaces the default panic message with one whose text is masked, written to `out`.
pub fn install_panic_hook(masker: Masker, out: Arc<Mutex<dyn Write + Send>>) {
    std::panic::set_hook(Box::new(move |info| {
        let payload = info.payload();
        let message = payload
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "Box<dyn Any>".to_string());
        let at = info
            .location()
            .map(|l| format!(" at {}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_default();
        let thread = std::thread::current();
        let name = thread.name().unwrap_or("<unnamed>");
        let text = masker.apply(&format!("thread '{name}' panicked{at}:\n{message}\n"));
        let mut out = out.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = out.write_all(text.as_bytes());
        let _ = out.flush();
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canary() -> Masker {
        let masker = Masker::default();
        masker.add(&BTreeMap::from([(
            "SLACK_BOT_TOKEN".to_string(),
            "xoxb-canary-4f1d9c".to_string(),
        )]));
        masker
    }

    #[test]
    fn masks_every_value_added_so_far() {
        let masker = canary();
        assert_eq!(
            masker.apply("token xoxb-canary-4f1d9c here"),
            "token ${SLACK_BOT_TOKEN} here"
        );
        masker.add(&BTreeMap::from([(
            "SLACK_APP_TOKEN".to_string(),
            "xapp-canary-77ab01".to_string(),
        )]));
        assert_eq!(masker.apply("xapp-canary-77ab01"), "${SLACK_APP_TOKEN}");
        assert_eq!(
            Masker::default().apply("xoxb-canary-4f1d9c"),
            "xoxb-canary-4f1d9c"
        );
    }

    #[derive(Clone, Default)]
    struct Shared(Arc<Mutex<Vec<u8>>>);

    impl Write for Shared {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn masks_panic_messages() {
        let written = Shared::default();
        let previous = std::panic::take_hook();
        install_panic_hook(canary(), Arc::new(Mutex::new(written.clone())));
        let outcome = std::panic::catch_unwind(|| {
            panic!("can't parse xoxb-canary-4f1d9c");
        });
        std::panic::set_hook(previous);
        assert!(outcome.is_err());
        let text = String::from_utf8(written.0.lock().unwrap().clone()).unwrap();
        assert!(
            text.ends_with(":\ncan't parse ${SLACK_BOT_TOKEN}\n"),
            "{text}"
        );
        assert!(text.starts_with("thread '"), "{text}");
        assert!(!text.contains("canary"));
    }
}

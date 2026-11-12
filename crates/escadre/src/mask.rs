//! The last line of defense for secret values (M4 spec §2.4): every string Escadre prints goes
//! through [`Masker::apply`] with the values resolved so far, and what plugins say through
//! [`Masker::apply_to_plugin_output`] with every value Escadre knows.

use std::collections::BTreeMap;
use std::io::Write;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// The values Escadre masks with, shared by the output, plugin stderr and the panic hook: those
/// resolved so far, for everything printed, and every value it could know, for what plugins say.
#[derive(Clone, Default)]
pub struct Masker {
    resolved: Arc<Mutex<BTreeMap<String, String>>>,
    /// Name and value pairs: a name `.env` sets twice has both values.
    known: Arc<Mutex<Vec<(String, String)>>>,
}

impl Masker {
    /// Adds `values` (name to value) to what everything printed is masked with.
    pub fn add(&self, values: &BTreeMap<String, String>) {
        let mut resolved = locked(&self.resolved);
        resolved.extend(values.iter().map(|(k, v)| (k.clone(), v.clone())));
    }

    /// Adds `values` to what plugins' output alone is masked with.
    pub fn add_known(&self, values: &[(String, String)]) {
        locked(&self.known).extend_from_slice(values);
    }

    /// `text` with every resolved value written `${NAME}`. The locks are held only to copy, so
    /// nothing that can panic runs under them and the panic hook never waits on its own thread.
    pub fn apply(&self, text: &str) -> String {
        let resolved = locked(&self.resolved).clone();
        escadre_provider::mask(text, &resolved)
    }

    /// `apply`, plus every known value: for what a plugin prints. Each value is masked in one
    /// pass with the others, longest first, except a second value of one name, in a pass after.
    pub fn apply_to_plugin_output(&self, text: &str) -> String {
        let mut passes = vec![locked(&self.resolved).clone()];
        let known = locked(&self.known).clone();
        for (name, value) in known {
            let free = passes
                .iter_mut()
                .find(|pass| pass.get(&name).is_none_or(|v| *v == value));
            match free {
                Some(pass) => {
                    pass.insert(name, value);
                }
                None => passes.push(BTreeMap::from([(name, value)])),
            }
        }
        passes.iter().fold(text.to_string(), |text, pass| {
            escadre_provider::mask(&text, pass)
        })
    }
}

/// `lock`'s guard, even when poisoned: what it guards is only ever extended, copied or written
/// to, so it's still whole.
fn locked<T: ?Sized>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Replaces the default panic message with one whose text is masked, written to `out`. A panic
/// can carry anything, a plugin's words included, so it's masked with every known value.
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
        let text =
            masker.apply_to_plugin_output(&format!("thread '{name}' panicked{at}:\n{message}\n"));
        let mut out = locked(&out);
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

    #[test]
    fn masks_plugin_output_with_every_known_value_too() {
        let masker = canary();
        masker.add_known(&[
            ("DOCS_ROOT".to_string(), "/srv/docs/root".to_string()),
            ("SLACK_APP_TOKEN".to_string(), "xapp-canary-1".to_string()),
            ("SLACK_APP_TOKEN".to_string(), "xapp-canary-2".to_string()),
        ]);
        let text = "xoxb-canary-4f1d9c /srv/docs/root xapp-canary-1 xapp-canary-2";
        assert_eq!(
            masker.apply_to_plugin_output(text),
            "${SLACK_BOT_TOKEN} ${DOCS_ROOT} ${SLACK_APP_TOKEN} ${SLACK_APP_TOKEN}"
        );
        assert_eq!(
            masker.apply(text),
            "${SLACK_BOT_TOKEN} /srv/docs/root xapp-canary-1 xapp-canary-2"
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

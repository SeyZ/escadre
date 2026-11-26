//! The last line of defense for secret values (M4 spec §2.4): every string Escadre prints goes
//! through [`Masker::apply`] with the values resolved so far, what plugins say through
//! [`Masker::apply_to_plugin_output`] with every value Escadre knows, and what hosts print
//! through [`Masker::apply_to_host_output`] with every value Escadre could have written there.
//! Values a provider finds on a host (`import`'s listings) mask everything from then on.

use std::collections::BTreeMap;
use std::io::Write;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Finds the values Escadre could have written on a host, as name and value pairs.
pub type HostValues = Box<dyn FnOnce() -> Vec<(String, String)> + Send>;

/// The values Escadre masks with, shared by the output, plugin stderr, hosts' lines and the panic
/// hook: those resolved so far, for everything printed, every value it could know, for what
/// plugins say, and every value it could have written on a host, for what hosts print.
#[derive(Clone, Default)]
pub struct Masker {
    resolved: Arc<Mutex<BTreeMap<String, String>>>,
    /// Name and value pairs a provider found, masking everything like `resolved`: a name that
    /// already has another value keeps both.
    found: Arc<Mutex<Vec<(String, String)>>>,
    /// Name and value pairs: a name `.env` sets twice has both values.
    known: Arc<Mutex<Vec<(String, String)>>>,
    /// Finds `host` the first time a host's line is shown, so a run whose hosts print nothing
    /// never looks for them.
    host_later: Arc<Mutex<Option<HostValues>>>,
    host: Arc<Mutex<Vec<(String, String)>>>,
}

impl Masker {
    /// Adds `values` (name to value) to what everything printed is masked with.
    pub fn add(&self, values: &BTreeMap<String, String>) {
        let mut resolved = locked(&self.resolved);
        resolved.extend(values.iter().map(|(k, v)| (k.clone(), v.clone())));
    }

    /// Adds `values` a provider found on a host (M7 spec §3.3, `ImportedAgent.vars`) to what
    /// everything printed is masked with. Unlike `add`, a name that already has another value
    /// keeps both, so a found value never unmasks one resolved before.
    pub fn add_found(&self, values: &[(String, String)]) {
        locked(&self.found).extend_from_slice(values);
    }

    /// Adds `values` to what plugins' output alone is masked with.
    pub fn add_known(&self, values: &[(String, String)]) {
        locked(&self.known).extend_from_slice(values);
    }

    /// Has `find` give, the first time a host's line is shown, the values that line is masked
    /// with besides the resolved ones.
    pub fn add_host_values_later(&self, find: HostValues) {
        *locked(&self.host_later) = Some(find);
    }

    /// `text` with every resolved and found value written `${NAME}`. The locks are held only to
    /// copy, so nothing that can panic runs under them and the panic hook never waits on its own
    /// thread.
    pub fn apply(&self, text: &str) -> String {
        self.apply_with(text, Vec::new())
    }

    /// `apply`, plus every known value: for what a plugin prints.
    pub fn apply_to_plugin_output(&self, text: &str) -> String {
        let known = locked(&self.known).clone();
        self.apply_with(text, known)
    }

    /// `apply`, plus every value Escadre could have written on a host: for a line a host printed.
    /// The first call finds those values, under a lock the panic hook never takes; another thread
    /// showing a line meanwhile waits for them.
    pub fn apply_to_host_output(&self, text: &str) -> String {
        {
            let mut later = locked(&self.host_later);
            if let Some(find) = later.take() {
                let found = find();
                locked(&self.host).extend(found);
            }
        }
        let host = locked(&self.host).clone();
        self.apply_with(text, host)
    }

    /// The resolved and found values, plus `extra`, masked in one pass (M4 spec §2.3): longest
    /// value first, ties broken by name, so a second value of one name is just one more value.
    /// The layers only decide which values apply.
    fn apply_with(&self, text: &str, extra: Vec<(String, String)>) -> String {
        let mut values: Vec<(String, String)> =
            locked(&self.resolved).clone().into_iter().collect();
        values.extend(locked(&self.found).clone());
        values.extend(extra);
        escadre_provider::mask_pairs(text, &values)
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

    fn pairs(values: &[(&str, &str)]) -> Vec<(String, String)> {
        values
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn masks_every_value_in_one_pass_longest_first() {
        type Values = &'static [(&'static str, &'static str)];
        /// Resolved values, found values, a text and how it prints.
        type Case = (Values, Values, &'static str, &'static str);
        // A found value under a name that already has another one, with a shorter value inside.
        const MINE: (&str, &str) = ("SLACK_BOT_TOKEN", "xoxb-mine-999");
        let cases: [Case; 5] = [
            (
                &[MINE],
                &[("SLACK_BOT_TOKEN", "xoxb-1111-theirs"), ("DEBUG", "1")],
                "xoxb-1111-theirs 1",
                "${SLACK_BOT_TOKEN} ${DEBUG}",
            ),
            (
                &[MINE, ("PORT", "8080")],
                &[("SLACK_BOT_TOKEN", "xoxb-8080-secretpart")],
                "xoxb-8080-secretpart :8080",
                "${SLACK_BOT_TOKEN} :${PORT}",
            ),
            (
                &[],
                &[
                    ("SLACK_BOT_TOKEN", "xoxb-aaaa-first"),
                    ("SLACK_BOT_TOKEN", "xoxb-true-second"),
                    ("FLAG", "true"),
                ],
                "xoxb-aaaa-first xoxb-true-second",
                "${SLACK_BOT_TOKEN} ${SLACK_BOT_TOKEN}",
            ),
            (
                &[("T", "abc")],
                &[("T", "abcdef")],
                "abcdef abc",
                "${T} ${T}",
            ),
            // One value under two names: ties go by name, whichever layer holds it.
            (
                &[("ZED_TOKEN", "abc123")],
                &[("ALPHA", "abc123")],
                "abc123",
                "${ALPHA}",
            ),
        ];
        for (resolved, found, text, masked) in cases {
            let masker = Masker::default();
            masker.add(&pairs(resolved).into_iter().collect());
            masker.add_found(&pairs(found));
            masker.add_host_values_later(Box::new(Vec::new));
            assert_eq!(masker.apply(text), masked, "{text}");
            assert_eq!(masker.apply_to_plugin_output(text), masked, "{text}");
            assert_eq!(masker.apply_to_host_output(text), masked, "{text}");
        }
    }

    #[test]
    fn masks_second_values_of_known_and_host_names_in_the_same_pass() {
        let masker = Masker::default();
        masker.add(&pairs(&[("DEBUG", "1")]).into_iter().collect());
        masker.add_known(&pairs(&[
            ("SLACK_APP_TOKEN", "xapp-1-first"),
            ("SLACK_APP_TOKEN", "xapp-1111-second"),
        ]));
        masker.add_host_values_later(Box::new(|| {
            pairs(&[("BOT_TOKEN", "1234:first"), ("BOT_TOKEN", "1111:second")])
        }));
        assert_eq!(
            masker.apply_to_plugin_output("xapp-1111-second xapp-1-first 1"),
            "${SLACK_APP_TOKEN} ${SLACK_APP_TOKEN} ${DEBUG}"
        );
        assert_eq!(
            masker.apply_to_host_output("1111:second 1234:first 1"),
            "${BOT_TOKEN} ${BOT_TOKEN} ${DEBUG}"
        );
    }

    #[test]
    fn masks_what_hosts_print_with_values_it_finds_the_first_time_one_shows() {
        let masker = canary();
        let fills = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = fills.clone();
        masker.add_host_values_later(Box::new(move || {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            vec![(
                "ALERTS_BOT_TOKEN".to_string(),
                "1234:canary-telegram-9e2".to_string(),
            )]
        }));
        let text = "xoxb-canary-4f1d9c 1234:canary-telegram-9e2";
        assert_eq!(
            masker.apply(text),
            "${SLACK_BOT_TOKEN} 1234:canary-telegram-9e2"
        );
        assert_eq!(fills.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(
            masker.apply_to_host_output(text),
            "${SLACK_BOT_TOKEN} ${ALERTS_BOT_TOKEN}"
        );
        assert_eq!(
            masker.apply_to_host_output("1234:canary-telegram-9e2"),
            "${ALERTS_BOT_TOKEN}"
        );
        assert_eq!(fills.load(std::sync::atomic::Ordering::SeqCst), 1);
        // The rest of the output keeps the values resolved so far.
        assert_eq!(
            masker.apply(text),
            "${SLACK_BOT_TOKEN} 1234:canary-telegram-9e2"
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
        let all = String::from_utf8(written.0.lock().unwrap().clone()).unwrap();
        // The hook is process-wide, so a test panicking on another thread meanwhile writes here
        // too: keep only this thread's message.
        let own = "thread 'mask::tests::masks_panic_messages' ";
        let text = all
            .match_indices("thread '")
            .map(|(i, _)| i)
            .chain([all.len()])
            .collect::<Vec<_>>()
            .windows(2)
            .map(|w| &all[w[0]..w[1]])
            .find(|chunk| chunk.starts_with(own))
            .unwrap_or_else(|| panic!("{all}"));
        assert!(!all.contains("canary"));
        assert!(
            text.ends_with(":\ncan't parse ${SLACK_BOT_TOKEN}\n"),
            "{text}"
        );
        assert!(text.starts_with("thread '"), "{text}");
        assert!(!text.contains("canary"));
    }
}

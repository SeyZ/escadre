//! Secret values and masking (M4 spec §2.3).

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

/// A resolved value, or a placeholder. `Debug` never shows it. Serializes as a plain string,
/// for the plugin protocol only.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: String) -> Self {
        Secret(value)
    }

    /// Holds `${NAME}`.
    pub fn placeholder(name: &str) -> Self {
        Secret(format!("${{{name}}}"))
    }

    /// True for `${NAME}`. A value can't hold `$`, `{` or `}` (M4 spec §2.1).
    pub fn is_placeholder(&self) -> bool {
        self.0.starts_with("${") && self.0.ends_with('}')
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(***)")
    }
}

/// `text` with each occurrence of each value written `${NAME}`, `values` mapping names to values.
/// Longest value first, ties broken by name; each value is found left to right, without overlaps,
/// and text already replaced is never scanned again. Empty values are skipped.
pub fn mask(text: &str, values: &BTreeMap<String, String>) -> String {
    mask_in_one_pass(text, values.iter().map(|(n, v)| (n.as_str(), v.as_str())))
}

/// [`mask`] with name and value pairs, where a name can have several values: every value is
/// masked in the same pass, by the same rule.
pub fn mask_pairs(text: &str, pairs: &[(String, String)]) -> String {
    mask_in_one_pass(text, pairs.iter().map(|(n, v)| (n.as_str(), v.as_str())))
}

fn mask_in_one_pass<'a>(text: &str, pairs: impl Iterator<Item = (&'a str, &'a str)>) -> String {
    let mut order: Vec<(&str, &str)> = pairs.filter(|(_, v)| !v.is_empty()).collect();
    // The value breaks the last ties, so the order never depends on how the pairs came.
    order.sort_by(|(a, x), (b, y)| {
        y.len()
            .cmp(&x.len())
            .then_with(|| a.cmp(b))
            .then_with(|| x.cmp(y))
    });
    order.dedup();
    // Pieces of the result: `(text, masked)`. Masked pieces are never scanned again.
    let mut pieces: Vec<(String, bool)> = vec![(text.to_string(), false)];
    for (name, value) in order {
        let mut next = Vec::with_capacity(pieces.len());
        for (piece, masked) in pieces {
            if masked || !piece.contains(value) {
                next.push((piece, masked));
                continue;
            }
            let mut rest = piece.as_str();
            while let Some(at) = rest.find(value) {
                if at > 0 {
                    next.push((rest[..at].to_string(), false));
                }
                next.push((format!("${{{name}}}"), true));
                rest = &rest[at + value.len()..];
            }
            if !rest.is_empty() {
                next.push((rest.to_string(), false));
            }
        }
        pieces = next;
    }
    pieces.into_iter().map(|(piece, _)| piece).collect()
}

/// The values of `vars` that aren't placeholders, by name, ready for [`mask`].
pub fn values_of(vars: &BTreeMap<String, Secret>) -> BTreeMap<String, String> {
    vars.iter()
        .filter(|(_, secret)| !secret.is_placeholder())
        .map(|(name, secret)| (name.clone(), secret.expose().to_string()))
        .collect()
}

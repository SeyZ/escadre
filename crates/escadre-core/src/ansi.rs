//! ANSI colors, each closed with its own reset code.

fn paint(on: bool, open: u8, close: u8, text: &str) -> String {
    if on {
        format!("\x1b[{open}m{text}\x1b[{close}m")
    } else {
        text.to_string()
    }
}

pub(crate) fn red(on: bool, text: &str) -> String {
    paint(on, 31, 39, text)
}

pub(crate) fn green(on: bool, text: &str) -> String {
    paint(on, 32, 39, text)
}

pub(crate) fn yellow(on: bool, text: &str) -> String {
    paint(on, 33, 39, text)
}

pub(crate) fn cyan(on: bool, text: &str) -> String {
    paint(on, 36, 39, text)
}

pub(crate) fn dim(on: bool, text: &str) -> String {
    paint(on, 2, 22, text)
}

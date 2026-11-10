use std::io::{BufRead, Write};

/// Prints `question` and reads one line: `y` or `yes`, in any case, is a yes. End of input is a no.
pub fn confirm(
    question: &str,
    input: &mut dyn BufRead,
    output: &mut dyn Write,
) -> std::io::Result<bool> {
    output.write_all(question.as_bytes())?;
    output.flush()?;
    let mut answer = String::new();
    input.read_line(&mut answer)?;
    let answer = answer.trim().to_lowercase();
    Ok(answer == "y" || answer == "yes")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(typed: &str) -> (bool, String) {
        let mut output = Vec::new();
        let yes = confirm(
            "  Apply these changes? (y/N) ",
            &mut typed.as_bytes(),
            &mut output,
        )
        .unwrap();
        (yes, String::from_utf8(output).unwrap())
    }

    #[test]
    fn accepts_y_or_yes_in_any_case() {
        assert_eq!(
            ask("y\n"),
            (true, "  Apply these changes? (y/N) ".to_string())
        );
        assert!(ask("YES\n").0 && ask(" Yes \n").0);
        assert!(!ask("\n").0 && !ask("no\n").0 && !ask("").0 && !ask("yep\n").0);
    }
}

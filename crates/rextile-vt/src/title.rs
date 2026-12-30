//! The pane's window title: `session · tab · block — program title`.

/// Starts the title of a pane that isn't live.
pub const DISCONNECTED: &str = "[disconnected] ";

/// The window title for a block's labels and its program's title.
pub fn compose(session: &str, tab: &str, block: &str, program: &str) -> String {
    let mut title = [session, tab, block]
        .map(clean)
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    let program = clean(program);
    if !program.is_empty() && program != clean(block) {
        title.push_str(" — ");
        title.push_str(&program);
    }
    title
}

/// `text` without control characters.
fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composes_titles() {
        assert_eq!(
            compose("work", "editor", "shell", "vim a.rs"),
            "work · editor · shell — vim a.rs"
        );
        assert_eq!(
            compose("work", "editor", "shell", "shell"),
            "work · editor · shell"
        );
        assert_eq!(compose("work", "", "shell", ""), "work · shell");
        assert_eq!(compose("w\x1b]x\x07", "t", "b", "p\n"), "w]x · t · b — p");
    }
}

//! Turning names from the hub into safe local file names.
//!
//! Names come from another machine, so they are treated as untrusted: no path
//! separators, no traversal, nothing Windows refuses to create.

const MAX_LEN: usize = 200;

const WINDOWS_RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Returns a single path component that is safe on every platform.
#[must_use]
pub fn safe_file_name(name: &str) -> String {
    let mut out: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();

    // Windows strips trailing dots and spaces, which can collide names.
    while out.ends_with(['.', ' ']) {
        out.pop();
    }
    let trimmed = out.trim_start();
    out = trimmed.to_owned();

    if out.is_empty() || out.chars().all(|c| c == '.') {
        return "file".to_owned();
    }
    let stem = out.split('.').next().unwrap_or_default();
    if WINDOWS_RESERVED
        .iter()
        .any(|r| r.eq_ignore_ascii_case(stem))
    {
        out.insert(0, '_');
    }
    if out.len() > MAX_LEN {
        let mut cut = MAX_LEN;
        while !out.is_char_boundary(cut) {
            cut -= 1;
        }
        out.truncate(cut);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::safe_file_name;

    #[test]
    fn keeps_ordinary_names() {
        assert_eq!(
            safe_file_name("Episode 01 - Pilot.webm"),
            "Episode 01 - Pilot.webm"
        );
        assert_eq!(safe_file_name("café ☕.txt"), "café ☕.txt");
    }

    #[test]
    fn blocks_traversal_and_separators() {
        assert_eq!(safe_file_name("../../etc/passwd"), ".._.._etc_passwd");
        assert_eq!(safe_file_name("..\\..\\boot.ini"), ".._.._boot.ini");
        assert_eq!(safe_file_name(".."), "file");
        assert_eq!(safe_file_name(""), "file");
        assert_eq!(safe_file_name("a/b"), "a_b");
    }

    #[test]
    fn handles_windows_quirks() {
        assert_eq!(safe_file_name("con.txt"), "_con.txt");
        assert_eq!(safe_file_name("notes. . "), "notes");
        assert_eq!(safe_file_name("what?.txt"), "what_.txt");
    }

    #[test]
    fn caps_length_on_char_boundary() {
        let long = "é".repeat(300);
        let safe = safe_file_name(&long);
        assert!(safe.len() <= 200);
        assert!(safe.chars().all(|c| c == 'é'));
    }
}

const PREFIX: &str = "wormation:credential:";

pub(super) fn encode(index: usize) -> String {
    format!("{PREFIX}{index}")
}

pub(crate) fn strip_prefix(value: &str) -> Option<&str> {
    // Older bundles and immutable package releases retain the original prefix.
    value
        .strip_prefix(PREFIX)
        .or_else(|| value.strip_prefix("rustmation:credential:"))
}

const FILE: &str = "vodka-shot.env";
const PREFIX: &str = "LARP_";
const TITLE_ARGS: &str = "LARP_TITLE_ARGS";

pub fn load() -> Vec<String> {
    let text = std::env::current_exe()
        .and_then(|program| std::fs::read_to_string(program.with_file_name(FILE)))
        .unwrap_or_default();
    let missing: Vec<(&str, &str)> = options(&text)
        .filter(|(name, _)| std::env::var_os(name).is_none())
        .collect();
    for (name, value) in &missing {
        unsafe { std::env::set_var(name, value) };
    }
    missing
        .iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect()
}

pub fn title_args(given: Vec<String>) -> Vec<String> {
    if !given.is_empty() {
        return given;
    }
    let saved = std::env::var(TITLE_ARGS).unwrap_or_default();
    saved.split_whitespace().map(str::to_owned).collect()
}

fn options(text: &str) -> impl Iterator<Item = (&str, &str)> {
    text.lines()
        .filter_map(|line| line.split_once('='))
        .map(|(name, value)| (name.trim(), value.trim()))
        .filter(|(name, _)| name.starts_with(PREFIX))
}

#[cfg(test)]
mod tests {
    use super::options;

    #[test]
    fn only_named_layer_options_are_read() {
        let text =
            "# LARP_RT=off\r\nLARP_RESOLUTION = 1920x1080 \r\nPATH=C:\\\nLARP_EMPTY=\nnothing\n";
        let read: Vec<_> = options(text).collect();
        assert_eq!(read, [("LARP_RESOLUTION", "1920x1080"), ("LARP_EMPTY", "")]);
    }
}

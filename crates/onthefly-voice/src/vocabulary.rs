//! Names Whisper should expect to hear.
//!
//! A spoken command is full of names: "mở VnExpress", "vào Gmail". Whisper
//! spells a name it does not expect by ear ("vi en ếch-prét"). It can be
//! given a short piece of text that "came before" the audio; names in that
//! text are then spelled the way they are written there. That text is built
//! here: a built-in list of applications and sites, then the user's own
//! names.
//!
//! Whisper keeps only the end of this text (about 220 tokens), so the list
//! is short and the user's names come last, where they always survive.

/// Applications and sites people name in commands, international first,
/// then those common in Vietnam. Spelled as they should be written.
const BUILT_IN: &[&str] = &[
    "Safari", "Google Chrome", "Firefox", "Finder", "Terminal", "Word", "Excel", "PowerPoint", "Outlook", "Teams",
    "Zoom", "Slack", "Telegram", "Messenger", "WhatsApp", "Spotify", "Notion", "Figma", "Canva", "GitHub", "ChatGPT",
    "Claude", "Google", "Gmail", "YouTube", "Facebook", "Instagram", "TikTok", "LinkedIn", "Netflix", "Wikipedia",
    "Google Maps", "Google Drive", "Google Docs", "Zalo", "Shopee", "Lazada", "Tiki", "Grab", "MoMo", "VnExpress",
    "Tuổi Trẻ", "Thanh Niên", "Dân Trí", "Zing MP3", "CafeF", "VietnamNet", "OnTheFly",
];

/// At most this many of the user's own names are used, and this much of each.
const MAX_OWN: usize = 40;
const MAX_NAME_CHARS: usize = 40;

/// The user's names from the free text they typed in settings: one per line
/// or separated by commas.
pub fn parse(own: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for name in own.split(['\n', ',', ';']) {
        let name: String = name.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(MAX_NAME_CHARS).collect();
        if !name.is_empty() && !names.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
            names.push(name);
        }
        if names.len() == MAX_OWN {
            break;
        }
    }
    names
}

/// The text Whisper is told came just before the recording, for `language`.
pub fn prompt(language: &str, own: &[String]) -> String {
    let mut names: Vec<&str> = BUILT_IN.to_vec();
    for name in own {
        names.retain(|n| !n.eq_ignore_ascii_case(name));
        names.push(name);
    }
    let list = names.join(", ");
    // A carrier in the spoken language keeps Whisper in that language.
    match language {
        "vi" => format!("Mở {list}."),
        "ja" => format!("{list} を開く。"),
        _ => format!("Open {list}."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_names_are_cleaned_and_come_last() {
        let own = parse("  Belumind ,\n vnexpress\n\n  My   Bank App ;Belumind");
        assert_eq!(own, vec!["Belumind", "vnexpress", "My Bank App"]);
        let text = prompt("vi", &own);
        assert!(text.starts_with("Mở Safari"));
        assert!(text.ends_with("Belumind, vnexpress, My Bank App."));
        // The user's spelling replaces the built-in one.
        assert!(!text.contains("VnExpress"));
        assert!(prompt("en", &[]).starts_with("Open "));
        assert_eq!(parse(&"a,".repeat(100)).len(), 1);
        assert_eq!(parse(&(0..100).map(|i| format!("n{i}")).collect::<Vec<_>>().join(",")).len(), MAX_OWN);
    }
}

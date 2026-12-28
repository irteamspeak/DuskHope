//! What counts as the same text in a search, for the app and for the server.

/// The letters a sign stands for in a search, so that people find what others typed on another keyboard.
pub fn letters(c: char) -> impl Iterator<Item = char> {
    let same = match c {
        'ي' | 'ى' | 'ئ' => Some('ی'),
        'ك' => Some('ک'),
        'أ' | 'إ' | 'آ' | 'ٱ' => Some('ا'),
        'ؤ' => Some('و'),
        'ة' | 'ۀ' | 'ۂ' => Some('ه'),
        '٠'..='٩' => char::from_digit(c as u32 - '٠' as u32, 10),
        '۰'..='۹' => char::from_digit(c as u32 - '۰' as u32, 10),
        _ if unseen(c) => None,
        _ if c.is_whitespace() => Some(' '),
        _ => Some(c),
    };
    same.into_iter().flat_map(char::to_lowercase)
}

/// Half-spaces, diacritics, stretching, and signs that only change the direction. Also the hair space
/// that the app puts between some letters.
pub fn unseen(c: char) -> bool {
    matches!(c,
        '\u{00AD}' | '\u{0300}'..='\u{036F}' | '\u{0610}'..='\u{061A}' | '\u{061C}' | '\u{0640}' | '\u{064B}'..='\u{065F}' | '\u{0670}'
        | '\u{06D6}'..='\u{06ED}' | '\u{200A}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}')
}

/// A text as it is compared.
pub fn fold(text: &str) -> String {
    text.chars().flat_map(letters).collect()
}

/// Names that look the same are the same.
pub fn same_name(name: &str) -> String {
    let invisible = |c: char| c.is_control() || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}');
    let name: String = name.chars().filter(|c| !invisible(*c)).collect();
    name.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// What is looked for: every word, in any order.
#[derive(Default)]
pub struct Query {
    /// Each in the ways it may be written.
    pub words: Vec<Vec<String>>,
}

impl Query {
    pub fn new(text: &str) -> Self {
        let ways = |word: &str| {
            // Many type a space where a half-space belongs.
            let mut ways = vec![fold(word), fold(&word.replace('\u{200C}', " ")).trim().to_string()];
            ways.dedup();
            ways.retain(|w| !w.is_empty());
            ways
        };
        Self { words: text.split_whitespace().map(ways).filter(|w| !w.is_empty()).collect() }
    }

    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    /// `text` has gone through [`fold`].
    pub fn finds(&self, text: &str) -> bool {
        self.words.iter().all(|ways| ways.iter().any(|w| text.contains(w.as_str())))
    }
}

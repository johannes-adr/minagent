//! Text on its way to the speaker: [`SentenceSplitter`] cuts the model's streamed answer into
//! sentences so that speaking can start early, and [`speech_text`] removes the markdown a
//! synthesizer would read aloud.

/// A chunk that is cut at a comma must be at least this long (so that the first words are
/// spoken early, without making tiny pieces).
const EARLY_COMMA_CHARS: usize = 40;

/// Abbreviations (lowercase, without dots and spaces) after whose dot a sentence goes on.
/// Single letters (`z. B.`, `i. d. R.`) need no entry.
const ABBREVIATIONS: &[&str] = &[
    "zb", "dh", "ua", "zt", "uu", "va", "idr", "oä", "ev", "bzw", "ca", "evtl", "ggf", "inkl", "max", "min", "nr",
    "str", "vgl", "dr", "prof", "hr", "fr", "mr", "mrs", "ms", "st", "sog", "tel", "mio", "mrd", "ie", "eg", "vs",
    "approx", "dipl", "abb", "bd", "hrsg", "jh", "lt", "geb", "ges", "gem", "mwst", "ust", "std", "sek", "tsd",
];

/// Month names: a number and a dot before one of them is a date (`am 3. Mai`).
const MONTHS: &[&str] = &[
    "januar", "februar", "märz", "april", "mai", "juni", "juli", "august", "september", "oktober", "november",
    "dezember",
];

/// What a scan of the buffer found.
enum Scan {
    /// The first this many characters are a sentence.
    Cut(usize),
    /// No sentence is complete yet (or the end of the text must be seen to decide).
    Wait,
}

/// Cuts streamed text into sentences. Feed it fragments with [`push`](Self::push); it returns
/// every sentence that is complete. At `.`, `!`, `?`, `:` and line ends it cuts, but not in
/// numbers (`3.5`, `10:30`), abbreviations (`z. B.`, `d. h.`, `Dr.`), dates (`am 3. Mai`) or
/// addresses (`example.com`). The first chunk after a start also ends at a comma once it is
/// about 40 characters long. Fenced code blocks are dropped.
#[derive(Debug)]
pub struct SentenceSplitter {
    buf: String,
    /// Nothing was cut since the start or the last flush: a comma may end the chunk.
    early: bool,
    in_code: bool,
}

impl Default for SentenceSplitter {
    fn default() -> Self {
        Self { buf: String::new(), early: true, in_code: false }
    }
}

impl SentenceSplitter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds `text` and returns the sentences it completes, trimmed and without empty ones.
    pub fn push(&mut self, text: &str) -> Vec<String> {
        self.buf.push_str(text);
        self.drain(false)
    }

    /// Ends the text: whatever is left is a last sentence. The splitter can be used again; its
    /// next chunk is an early one again (e.g. speech after a tool call).
    pub fn finish(&mut self) -> Vec<String> {
        let sentences = self.drain(true);
        self.early = true;
        self.in_code = false;
        sentences
    }

    fn drain(&mut self, finishing: bool) -> Vec<String> {
        let mut sentences = Vec::new();
        loop {
            let chars: Vec<char> = self.buf.chars().collect();
            let Some((sentence, used)) = self.next(&chars, finishing) else {
                break;
            };
            self.buf = chars[used..].iter().collect();
            if let Some(sentence) = sentence {
                sentences.push(sentence);
                self.early = false;
            }
        }
        if finishing {
            self.buf.clear();
        }
        sentences
    }

    /// The next piece of `chars`: what to speak (if anything) and how many characters it used.
    fn next(&mut self, chars: &[char], finishing: bool) -> Option<(Option<String>, usize)> {
        let lead = chars.iter().take_while(|c| c.is_whitespace()).count();
        let rest = &chars[lead..];
        if rest.is_empty() {
            return None;
        }
        if self.in_code || rest.starts_with(&['`', '`', '`']) {
            return self.code_line(chars, lead, finishing);
        }
        if rest.len() < 3 && !finishing && ['`', '`', '`'].starts_with(rest) {
            return None; // maybe the start of a fence
        }
        let cut = match scan(chars, lead, self.early, finishing) {
            Scan::Cut(n) => n,
            Scan::Wait if finishing => chars.len(),
            Scan::Wait => return None,
        };
        let text: String = chars[lead..cut].iter().collect();
        let text = text.trim();
        Some(((!text.is_empty()).then(|| text.to_owned()), cut))
    }

    /// A line of a fenced code block (or its fence): dropped, and the fence toggles the mode.
    fn code_line(&mut self, chars: &[char], lead: usize, finishing: bool) -> Option<(Option<String>, usize)> {
        let end = match chars[lead..].iter().position(|&c| c == '\n') {
            Some(n) => lead + n + 1,
            None if finishing => chars.len(),
            None => return None,
        };
        if chars[lead..end].starts_with(&['`', '`', '`']) {
            self.in_code = !self.in_code;
        }
        Some((None, end))
    }
}

/// Where the sentence that starts at `start` (after leading whitespace) ends.
fn scan(chars: &[char], start: usize, early: bool, finishing: bool) -> Scan {
    let len = chars.len();
    let mut i = start;
    while i < len {
        match chars[i] {
            '\n' => return Scan::Cut(i + 1),
            '.' | '!' | '?' | '…' => {
                let mut j = i;
                while j < len && matches!(chars[j], '.' | '!' | '?' | '…') {
                    j += 1;
                }
                let dots = j - i;
                while j < len && is_closer(chars[j]) {
                    j += 1;
                }
                if j >= len {
                    return if finishing { Scan::Cut(len) } else { Scan::Wait };
                }
                if chars[j].is_whitespace() {
                    let single_dot = dots == 1 && chars[i] == '.';
                    match if single_dot { dot_verdict(chars, i, j, finishing) } else { Verdict::Boundary } {
                        Verdict::Boundary => return Scan::Cut(j),
                        Verdict::NeedMore => return Scan::Wait,
                        Verdict::Goes => {}
                    }
                }
                i = j;
            }
            ':' => match chars.get(i + 1) {
                Some(next) if next.is_whitespace() => return Scan::Cut(i + 1),
                Some(_) => i += 1,
                None if finishing => return Scan::Cut(len),
                None => return Scan::Wait,
            },
            ',' if early && i - start >= EARLY_COMMA_CHARS => match chars.get(i + 1) {
                Some(next) if next.is_whitespace() => return Scan::Cut(i + 1),
                Some(_) => i += 1,
                None => return Scan::Wait,
            },
            _ => i += 1,
        }
    }
    Scan::Wait
}

/// Characters that may follow the end of a sentence before the space: closing quotes and
/// brackets, and the markers of emphasis.
fn is_closer(c: char) -> bool {
    matches!(c, '"' | '\'' | ')' | ']' | '»' | '”' | '’' | '“' | '*' | '_' | '`')
}

enum Verdict {
    Boundary,
    /// The dot belongs to an abbreviation, a number or a date.
    Goes,
    NeedMore,
}

/// Does the single dot at `dot` (followed by whitespace at `after`) end a sentence?
fn dot_verdict(chars: &[char], dot: usize, after: usize, finishing: bool) -> Verdict {
    let from = chars[..dot].iter().rposition(|c| c.is_whitespace()).map_or(0, |p| p + 1);
    let word: String = chars[from..dot].iter().collect();
    let word = word.trim_start_matches(|c: char| !c.is_alphanumeric());
    if word.is_empty() {
        return Verdict::Boundary;
    }
    let letters: String = word.chars().filter(|&c| c != '.').flat_map(char::to_lowercase).collect();
    let single_letter = letters.chars().count() == 1 && letters.chars().all(char::is_alphabetic);
    if single_letter || ABBREVIATIONS.contains(&letters.as_str()) {
        return Verdict::Goes;
    }
    if word.chars().all(|c| c.is_ascii_digit()) {
        return ordinal_verdict(chars, after, finishing);
    }
    Verdict::Boundary
}

/// A number and a dot, then a space: `am 3. Mai` and `der 3. oder 4.` go on, `Ich habe 3. Dann` ends.
fn ordinal_verdict(chars: &[char], after: usize, finishing: bool) -> Verdict {
    let mut k = after;
    while k < chars.len() && chars[k].is_whitespace() {
        if chars[k] == '\n' {
            return Verdict::Boundary;
        }
        k += 1;
    }
    let Some(&next) = chars.get(k) else {
        return if finishing { Verdict::Boundary } else { Verdict::NeedMore };
    };
    if next.is_lowercase() {
        return Verdict::Goes;
    }
    let end = chars[k..].iter().position(|c| !c.is_alphabetic()).map_or(chars.len(), |p| k + p);
    if end == chars.len() && !finishing {
        return Verdict::NeedMore;
    }
    let word: String = chars[k..end].iter().flat_map(|c| c.to_lowercase()).collect();
    if MONTHS.contains(&word.as_str()) { Verdict::Goes } else { Verdict::Boundary }
}

/// What to say for a piece of the answer: markdown removed (headings, list markers, emphasis,
/// code marks, tables), links and images replaced by their text, bare web addresses dropped.
/// Empty when nothing speakable is left.
pub fn speech_text(text: &str) -> String {
    let lines: Vec<String> = text.lines().map(clean_line).filter(|l| !l.is_empty()).collect();
    let joined = lines.join(" ");
    let spoken = joined.split_whitespace().collect::<Vec<_>>().join(" ");
    if spoken.chars().any(char::is_alphanumeric) { spoken } else { String::new() }
}

fn clean_line(line: &str) -> String {
    let line = line.trim();
    if is_rule(line) {
        return String::new();
    }
    let line = strip_block_marker(line);
    let line = if line.starts_with('|') { table_row(line) } else { line.to_owned() };
    inline(&line)
}

/// `---`, `***`, `___` and table separator rows (`|---|:--:|`).
fn is_rule(line: &str) -> bool {
    line.len() >= 3
        && line.chars().all(|c| matches!(c, '-' | '*' | '_' | '|' | ':' | ' ' | '='))
        && line.chars().filter(|c| matches!(c, '-' | '*' | '_' | '=')).count() >= 3
}

/// Removes a heading, quote, bullet or number at the start of a line.
fn strip_block_marker(line: &str) -> &str {
    let mut line = line;
    loop {
        let trimmed = line.trim_start();
        let stripped = trimmed
            .strip_prefix('>')
            .or_else(|| trimmed.trim_start_matches('#').strip_prefix(' ').filter(|_| trimmed.starts_with('#')))
            .or_else(|| ["- ", "* ", "+ ", "• "].iter().find_map(|m| trimmed.strip_prefix(m)))
            .or_else(|| {
                let digits = trimmed.chars().take_while(char::is_ascii_digit).count();
                let after = &trimmed[digits..];
                (digits > 0 && digits <= 3).then(|| after.strip_prefix(". ").or_else(|| after.strip_prefix(") "))).flatten()
            });
        match stripped {
            Some(rest) => line = rest,
            None => return trimmed,
        }
    }
}

/// The cells of a table row, separated by commas.
fn table_row(line: &str) -> String {
    let cells: Vec<&str> = line.trim_matches('|').split('|').map(str::trim).filter(|c| !c.is_empty()).collect();
    cells.join(", ")
}

/// Emphasis, code marks, links, images, HTML tags and addresses inside a line.
fn inline(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let prev = i.checked_sub(1).map(|p| chars[p]);
        let next = chars.get(i + 1).copied();
        match c {
            '!' if next == Some('[') => {
                if let Some((label, end)) = link(&chars, i + 1) {
                    out.push_str(&inline(&label));
                    i = end;
                    continue;
                }
            }
            '[' => {
                if let Some((label, end)) = link(&chars, i) {
                    out.push_str(&inline(&label));
                    i = end;
                    continue;
                }
            }
            '*' | '`' | '~' => {
                i += 1;
                continue;
            }
            // Emphasis marks at a word's edge; the underscore of snake_case stays.
            '_' if !(prev.is_some_and(char::is_alphanumeric) && next.is_some_and(char::is_alphanumeric)) => {
                i += 1;
                continue;
            }
            '<' if next.is_some_and(|n| n.is_ascii_alphabetic() || n == '/') => {
                if let Some(end) = chars[i..].iter().position(|&c| c == '>') {
                    i += end + 1;
                    continue;
                }
            }
            'h' if prev.is_none_or(|p| !p.is_alphanumeric()) => {
                if let Some(end) = web_address(&chars, i) {
                    i = end;
                    continue;
                }
            }
            _ => {}
        }
        out.push(c);
        i += 1;
    }
    out
}

/// A `[label](target)` at `at`: the label and the index after it.
fn link(chars: &[char], at: usize) -> Option<(String, usize)> {
    let close = at + chars[at..].iter().position(|&c| c == ']')?;
    if chars.get(close + 1) != Some(&'(') {
        return None;
    }
    let end = close + 2 + chars[close + 2..].iter().position(|&c| c == ')')?;
    Some((chars[at + 1..close].iter().collect(), end + 1))
}

/// The end of a `http(s)://…` address starting at `at`, if there is one.
fn web_address(chars: &[char], at: usize) -> Option<usize> {
    let rest: String = chars[at..chars.len().min(at + 8)].iter().collect();
    if !(rest.starts_with("http://") || rest.starts_with("https://")) {
        return None;
    }
    let mut end = at;
    while end < chars.len() && !chars[end].is_whitespace() {
        end += 1;
    }
    // A sentence's own punctuation does not belong to the address.
    while end > at && matches!(chars[end - 1], '.' | ',' | ';' | ':' | '!' | '?' | ')' | '"') {
        end -= 1;
    }
    Some(end)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// All sentences of `fragments` pushed one after the other, then finished.
    fn split(fragments: &[&str]) -> Vec<String> {
        let mut splitter = SentenceSplitter::new();
        let mut out: Vec<String> = fragments.iter().flat_map(|f| splitter.push(f)).collect();
        out.extend(splitter.finish());
        out
    }

    #[test]
    fn sentences_end_at_dot_question_exclamation_and_colon() {
        assert_eq!(
            split(&["Hallo Welt. Wie geht es dir? Gut! Das war es: nichts mehr."]),
            ["Hallo Welt.", "Wie geht es dir?", "Gut!", "Das war es:", "nichts mehr."]
        );
        assert_eq!(split(&["Eins\nZwei\n\nDrei"]), ["Eins", "Zwei", "Drei"]);
    }

    #[test]
    fn a_sentence_is_held_back_until_its_end_is_certain() {
        let mut splitter = SentenceSplitter::new();
        assert!(splitter.push("Das ist ein Satz").is_empty());
        assert!(splitter.push(".").is_empty()); // maybe 3.5 or a link
        assert_eq!(splitter.push(" Der"), ["Das ist ein Satz."]);
        assert!(splitter.push(" nächste").is_empty());
        assert_eq!(splitter.finish(), ["Der nächste"]);
        assert!(splitter.finish().is_empty());
    }

    #[test]
    fn fragments_of_any_size_give_the_same_sentences() {
        let text = "Es ist z. B. 3.5 Grad warm, d. h. kühl. Dr. Müller kommt am 3. Mai um 10:30 Uhr! Ok?";
        let whole = split(&[text]);
        let chars: Vec<String> = text.chars().map(String::from).collect();
        let by_char = split(&chars.iter().map(String::as_str).collect::<Vec<_>>());
        assert_eq!(whole, by_char);
        for size in [2, 5, 7, 13] {
            let pieces: Vec<String> = text.chars().collect::<Vec<_>>().chunks(size).map(|c| c.iter().collect()).collect();
            assert_eq!(split(&pieces.iter().map(String::as_str).collect::<Vec<_>>()), whole, "{size}");
        }
        assert_eq!(
            whole,
            ["Es ist z. B. 3.5 Grad warm, d. h. kühl.", "Dr. Müller kommt am 3. Mai um 10:30 Uhr!", "Ok?"]
        );
    }

    #[test]
    fn numbers_addresses_and_times_are_not_cut() {
        assert_eq!(split(&["Pi ist 3.14159 und kostet 2,50 Euro."]), ["Pi ist 3.14159 und kostet 2,50 Euro."]);
        assert_eq!(split(&["Siehe example.com oder www.test.de/x?a=1 jetzt."]), ["Siehe example.com oder www.test.de/x?a=1 jetzt."]);
        assert_eq!(split(&["Es ist 10:30 Uhr. Gleich 12:00."]), ["Es ist 10:30 Uhr.", "Gleich 12:00."]);
        assert_eq!(split(&["Version 1.2.3 ist da. Ja."]), ["Version 1.2.3 ist da.", "Ja."]);
    }

    #[test]
    fn german_abbreviations_do_not_end_a_sentence() {
        assert_eq!(split(&["Nimm z. B. Äpfel, d. h. Obst."]), ["Nimm z. B. Äpfel, d. h. Obst."]);
        assert_eq!(split(&["Das gilt z.B. hier u. a. dort, i. d. R. immer."]), ["Das gilt z.B. hier u. a. dort, i. d. R. immer."]);
        assert_eq!(split(&["Frau Prof. Dr. Meier kommt bzw. geht ca. um acht."]), ["Frau Prof. Dr. Meier kommt bzw. geht ca. um acht."]);
        assert_eq!(split(&["Das ist gut. Dann gehen wir."]), ["Das ist gut.", "Dann gehen wir."]);
    }

    #[test]
    fn dates_with_ordinal_dots_go_on_but_a_number_can_end_a_sentence() {
        assert_eq!(split(&["Am 3. Mai ist es so. Am 12. oder 13. Juni auch."]), ["Am 3. Mai ist es so.", "Am 12. oder 13. Juni auch."]);
        assert_eq!(split(&["Ich zähle bis 3. Dann ist Schluss."]), ["Ich zähle bis 3.", "Dann ist Schluss."]);
        // The decision waits for the word after the number.
        let mut splitter = SentenceSplitter::new();
        assert!(splitter.push("Am 3. Ma").is_empty());
        assert!(splitter.push("i ist es.").is_empty());
        assert_eq!(splitter.finish(), ["Am 3. Mai ist es."]);
    }

    #[test]
    fn ellipsis_quotes_and_emphasis_close_with_their_sentence() {
        assert_eq!(split(&["Moment... Ich schaue nach."]), ["Moment...", "Ich schaue nach."]);
        assert_eq!(split(&["Er sagte \"Ja.\" Dann ging er."]), ["Er sagte \"Ja.\"", "Dann ging er."]);
        assert_eq!(split(&["Das ist **wichtig.** Und das auch."]), ["Das ist **wichtig.**", "Und das auch."]);
    }

    #[test]
    fn the_first_chunk_may_end_at_a_comma_after_about_forty_characters() {
        let long = "Also wenn ich das richtig verstanden habe, dann brauchst du Milch, Eier und Brot. Danach, ja, nur Ruhe.";
        let mut splitter = SentenceSplitter::new();
        let out = splitter.push(long);
        // Cut at the first comma past 40 characters; later commas do not cut.
        assert_eq!(out, ["Also wenn ich das richtig verstanden habe,", "dann brauchst du Milch, Eier und Brot."]);
        assert_eq!(splitter.finish(), ["Danach, ja, nur Ruhe."]);
        // A short start does not cut at its comma.
        assert_eq!(split(&["Ja, gern, kein Problem. Ok."]), ["Ja, gern, kein Problem.", "Ok."]);
        // The comma of a number is no cut.
        let numbers = "Ich habe 123456789012345678901234567890123456789,5 Euro dabei und mehr.";
        assert_eq!(split(&[numbers]), [numbers]);
    }

    #[test]
    fn a_flush_ends_the_pending_text_and_makes_the_next_chunk_early_again() {
        let mut splitter = SentenceSplitter::new();
        assert_eq!(splitter.push("Moment, ich schaue nach"), Vec::<String>::new());
        assert_eq!(splitter.finish(), ["Moment, ich schaue nach"]);
        let again = splitter.push("Das ist ein langer Satz mit einem Komma nach vierzig Zeichen, ok. Rest");
        assert_eq!(again, ["Das ist ein langer Satz mit einem Komma nach vierzig Zeichen,", "ok."]);
    }

    #[test]
    fn fenced_code_is_not_spoken() {
        let text = "Hier der Code:\n```python\nprint(\"a. b\")\nx = 1.5\n```\nDas war er. Fertig.";
        assert_eq!(split(&[text]), ["Hier der Code:", "Das war er.", "Fertig."]);
        // Also when the fence arrives in small pieces, and when the block never closes.
        let pieces: Vec<String> = text.chars().map(String::from).collect();
        assert_eq!(split(&pieces.iter().map(String::as_str).collect::<Vec<_>>()), ["Hier der Code:", "Das war er.", "Fertig."]);
        assert_eq!(split(&["Vorher.\n```\nnie zu Ende. echt."]), ["Vorher."]);
    }

    #[test]
    fn empty_and_blank_input_gives_nothing() {
        assert!(split(&[]).is_empty());
        assert!(split(&["", "  \n\n ", ""]).is_empty());
        assert_eq!(split(&["  Hallo.  "]), ["Hallo."]);
    }

    #[test]
    fn markdown_is_removed_for_speech() {
        let cases = [
            ("# Titel", "Titel"),
            ("## Einkaufsliste:", "Einkaufsliste:"),
            ("- Milch", "Milch"),
            ("* Eier", "Eier"),
            ("1. Erstens", "Erstens"),
            ("12) Zwölftens", "Zwölftens"),
            ("> Zitat", "Zitat"),
            ("Das ist **sehr** wichtig und *auch* _das_.", "Das ist sehr wichtig und auch das."),
            ("Nutze `cargo test` hier.", "Nutze cargo test hier."),
            ("Siehe [die Doku](https://example.com/doc) jetzt.", "Siehe die Doku jetzt."),
            ("![Ein Bild](bild.png) davor", "Ein Bild davor"),
            ("Gehe auf https://example.com/a?b=1. Dann weiter.", "Gehe auf . Dann weiter."),
            ("Der Wert snake_case bleibt.", "Der Wert snake_case bleibt."),
            ("~~alt~~ neu", "alt neu"),
            ("<b>fett</b> und <br/> mehr", "fett und mehr"),
            ("| Name | Wert |", "Name, Wert"),
            ("  viel   Platz  ", "viel Platz"),
            ("- **Milch**: 2 Liter", "Milch: 2 Liter"),
            ("- [ ] offen", "[ ] offen"),
            ("3 < 5 und 5 > 3", "3 < 5 und 5 > 3"),
        ];
        for (input, expected) in cases {
            assert_eq!(speech_text(input), expected, "{input:?}");
        }
    }

    #[test]
    fn text_without_words_is_not_spoken() {
        for input in ["", "---", "***", "|---|:--:|", "...", "**", "```", "- ", "👍"] {
            assert_eq!(speech_text(input), "", "{input:?}");
        }
    }

    #[test]
    fn several_lines_are_joined_to_one_text() {
        assert_eq!(speech_text("- eins\n- zwei\n\n- drei"), "eins zwei drei");
    }
}

//! Cypher as the editor sees it: words to colour, and what could complete the word being typed.
//! Only a scanner. Whether a statement is right is for the server to say.

use std::collections::BTreeSet;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Plain,
    Keyword,
    Function,
    Text,
    Number,
    Comment,
    /// A label or relationship type, with its colon.
    Label,
    Param,
}

impl Kind {
    pub fn css(self) -> &'static str {
        match self {
            Kind::Plain => "",
            Kind::Keyword => "k",
            Kind::Function => "f",
            Kind::Text => "s",
            Kind::Number => "n",
            Kind::Comment => "c",
            Kind::Label => "l",
            Kind::Param => "p",
        }
    }
}

const KEYWORDS: &[&str] = &[
    "ALL", "AND", "ANY", "AS", "ASC", "BY", "CALL", "CASE", "CONSTRAINT", "CONTAINS", "CREATE", "DELETE", "DESC",
    "DETACH", "DISTINCT", "DROP", "ELSE", "END", "ENDS", "EXISTS", "EXPLAIN", "FALSE", "FOR", "FOREACH", "IF", "IN",
    "INDEX", "INDEXES", "IS", "LIMIT", "MATCH", "MERGE", "NONE", "NOT", "NULL", "ON", "OPTIONAL", "OR", "ORDER",
    "PROFILE", "REMOVE", "REQUIRE", "RETURN", "SET", "SHOW", "SINGLE", "SKIP", "STARTS", "THEN", "TRUE", "UNION",
    "UNIQUE", "UNWIND", "WHEN", "WHERE", "WITH", "XOR", "YIELD",
];

const FUNCTIONS: &[&str] = &[
    "abs", "avg", "ceil", "coalesce", "collect", "count", "date", "datetime", "endNode", "exp", "floor", "head", "id",
    "keys", "labels", "last", "left", "length", "log", "max", "min", "nodes", "percentileCont", "properties", "rand",
    "range", "reduce", "relationships", "replace", "reverse", "right", "round", "shortestPath", "sign", "size", "split",
    "sqrt", "startNode", "stDev", "substring", "sum", "tail", "toFloat", "toInteger", "toLower", "toString", "toUpper",
    "trim", "type",
];

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Splits the whole text, so that the pieces put together are the text again.
pub fn tokens(text: &str) -> Vec<(Kind, &str)> {
    let mut out: Vec<(Kind, &str)> = Vec::new();
    // Inside `[` or `(` a colon starts a label; inside `{` (or `CASE`) it does not.
    let mut open = Vec::new();
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        let rest = &text[at..];
        let run = |from: usize, f: fn(char) -> bool| from + rest[from..].find(|c| !f(c)).unwrap_or(rest.len() - from);
        let (kind, len) = if rest.starts_with("//") {
            (Kind::Comment, rest.find('\n').unwrap_or(rest.len()))
        } else if rest.starts_with("/*") {
            (Kind::Comment, rest[2..].find("*/").map_or(rest.len(), |i| i + 4))
        } else if c == '\'' || c == '"' {
            let mut escaped = false;
            let end = rest[1..].find(|d| {
                let ends = d == c && !escaped;
                escaped = d == '\\' && !escaped;
                ends
            });
            (Kind::Text, end.map_or(rest.len(), |i| i + 2))
        } else if c == '`' {
            (Kind::Plain, rest[1..].find('`').map_or(rest.len(), |i| i + 2))
        } else if c == '$' && rest[1..].starts_with(is_word) {
            (Kind::Param, run(1, is_word))
        } else if c == ':' && open.last() != Some(&'{') && rest[1..].starts_with(|c| is_word(c) || c == '`') {
            let quoted = rest[1..].starts_with('`').then(|| rest[2..].find('`').map_or(rest.len(), |i| i + 3));
            (Kind::Label, quoted.unwrap_or_else(|| run(1, is_word)))
        } else if c.is_ascii_digit() {
            // `1..3` is a range, not a decimal point.
            let whole = run(1, is_word);
            let decimal = rest[whole..].starts_with('.') && rest[whole + 1..].starts_with(|c: char| c.is_ascii_digit());
            (Kind::Number, if decimal { run(whole + 1, is_word) } else { whole })
        } else if is_word(c) {
            let len = run(0, is_word);
            let word = &rest[..len];
            let property = out.last().is_some_and(|(_, t)| t.ends_with('.') && !t.ends_with(".."));
            let called = rest[len..].trim_start().starts_with('(');
            let kind = if property {
                Kind::Plain
            } else if called && FUNCTIONS.iter().any(|f| f.eq_ignore_ascii_case(word)) {
                Kind::Function
            } else if KEYWORDS.iter().any(|k| k.eq_ignore_ascii_case(word)) {
                Kind::Keyword
            } else {
                Kind::Plain
            };
            (kind, len)
        } else {
            match c {
                '(' | '[' | '{' => open.push(c),
                ')' | ']' | '}' => {
                    open.pop();
                }
                _ => {}
            }
            (Kind::Plain, c.len_utf8())
        };
        let token = &rest[..len];
        match out.last_mut() {
            // Neighbouring plain pieces become one, but a word stays apart from what is before it.
            Some((Kind::Plain, last)) if kind == Kind::Plain && !is_word(c) && !last.ends_with('.') => {
                let start = at - last.len();
                *last = &text[start..at + len];
            }
            _ => out.push((kind, token)),
        }
        at += len;
    }
    out
}

/// Names that exist in the database, as far as the page has seen them.
#[derive(Default)]
pub struct Vocabulary {
    pub labels: Vec<String>,
    pub types: Vec<String>,
    pub properties: BTreeSet<String>,
}

/// What the word before `caret` (a byte index) could become: where that word starts, and up to
/// `max` replacements for it.
pub fn complete(text: &str, caret: usize, known: &Vocabulary, max: usize) -> (usize, Vec<String>) {
    let before = &text[..caret];
    let start = before.rfind(|c| !is_word(c)).map_or(0, |i| i + before[i..].chars().next().map_or(1, char::len_utf8));
    let word = &before[start..];
    let nothing = (start, Vec::new());
    // Not in a string or comment, and not in the middle of a word.
    let inside = tokens(before).last().is_some_and(|&(k, t)| match k {
        Kind::Comment => !t.ends_with("*/"),
        Kind::Text => t.len() < 2 || !t.ends_with(['\'', '"']),
        _ => false,
    });
    if inside || text[caret..].starts_with(is_word) || word.starts_with(|c: char| c.is_ascii_digit()) {
        return nothing;
    }
    let lead = before[..start].trim_end();
    // The innermost bracket that is still open.
    let mut depth = 0;
    let open = before[..start].chars().rev().find(|c| {
        match c {
            ')' | ']' | '}' => depth += 1,
            '(' | '[' | '{' if depth > 0 => depth -= 1,
            '(' | '[' | '{' => return true,
            _ => {}
        }
        false
    });
    let quoted = |names: &[String]| -> Vec<String> { names.iter().map(|n| crate::wire::cypher_name(n)).collect() };
    let after_label = lead.ends_with([':', '|', '&']);
    let candidates: Vec<String> = match open {
        Some('[') if after_label => quoted(&known.types),
        Some('(') if after_label => quoted(&known.labels),
        // `WHERE n:Per…`
        None if lead.ends_with(':') => quoted(&known.labels),
        _ if lead.ends_with('.') && !lead.ends_with("..") => {
            known.properties.iter().map(|n| crate::wire::cypher_name(n)).collect()
        }
        Some('{') if lead.ends_with(['{', ',']) => known.properties.iter().map(|n| crate::wire::cypher_name(n)).collect(),
        _ if word.is_empty() || lead.ends_with('$') => return nothing,
        _ => {
            let keywords = KEYWORDS.iter().map(|k| k.to_string());
            keywords.chain(FUNCTIONS.iter().map(|f| format!("{f}("))).collect()
        }
    };
    let lower = word.to_lowercase();
    let fits = |c: &String| c.trim_start_matches('`').to_lowercase().starts_with(&lower) && c != word;
    let mut found: Vec<String> = candidates.into_iter().filter(fits).collect();
    // A word that is complete already needs no list.
    if found.iter().any(|c| c.to_lowercase() == lower) {
        return nothing;
    }
    found.truncate(max);
    (start, found)
}

/// The editor counts in UTF-16 units, Rust in bytes.
pub fn byte_index(text: &str, utf16: usize) -> usize {
    let mut units = 0;
    for (i, c) in text.char_indices() {
        if units >= utf16 {
            return i;
        }
        units += c.len_utf16();
    }
    text.len()
}

pub fn utf16_index(text: &str, byte: usize) -> usize {
    text[..byte].encode_utf16().count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(text: &str) -> Vec<(Kind, &str)> {
        let all = tokens(text);
        assert_eq!(all.iter().map(|t| t.1).collect::<String>(), text, "nothing is lost");
        all.into_iter().filter(|(k, _)| *k != Kind::Plain).collect()
    }

    #[test]
    fn colours() {
        use Kind::*;
        assert_eq!(
            kinds("match (n:Person {name: 'O\\'Neil', x: 1.5})-[:KNOWS*1..3]->() // hi\nRETURN count(n), n.match, $p"),
            [
                (Keyword, "match"), (Label, ":Person"), (Text, "'O\\'Neil'"), (Number, "1.5"), (Label, ":KNOWS"),
                (Number, "1"), (Number, "3"), (Comment, "// hi"), (Keyword, "RETURN"), (Function, "count"), (Param, "$p"),
            ]
        );
        assert_eq!(kinds("/* a */ `match` (:`My Label`)"), [(Comment, "/* a */"), (Label, ":`My Label`")]);
        // Unfinished input, and characters of every size.
        for t in ["'open", "/* open", "`open", "é 日本 \"🙂", "$", ":", "1.", "", "(((", "}}"] {
            kinds(t);
        }
    }

    fn done(text: &str) -> Vec<String> {
        let known = Vocabulary {
            labels: vec!["Person".into(), "Project".into(), "Odd Name".into()],
            types: vec!["KNOWS".into()],
            properties: ["name".to_string(), "né".to_string()].into(),
        };
        let caret = text.find('^').unwrap();
        complete(&text.replace('^', ""), caret, &known, 5).1
    }

    #[test]
    fn completions_fit_the_place() {
        assert_eq!(done("MATCH (n:P^"), ["Person", "Project"]);
        assert_eq!(done("MATCH (n:^"), ["Person", "Project", "`Odd Name`"]);
        assert_eq!(done("MATCH (n:o^)"), ["`Odd Name`"]);
        assert_eq!(done("MATCH ()-[:^"), ["KNOWS"]);
        assert_eq!(done("MATCH (n) WHERE n.na^"), ["name"]);
        assert_eq!(done("MATCH (n {n^"), ["name", "né"]);
        assert_eq!(done("MATCH (n:Person {name: 'x'}) RET^"), ["RETURN"]);
        assert_eq!(done("RETURN cou^"), ["count("]);
    }

    #[test]
    fn completions_stay_out_of_the_way() {
        for t in ["RETURN 'mat^", "RETURN 1 // mat^", "MATCH^", "MATCH ^", "mat^ch", "MATCH (n:Person^", "RETURN 12^", "^", "[1..^"] {
            assert!(done(t).is_empty(), "{t}: {:?}", done(t));
        }
        assert_eq!(done("RETURN 'x' as^"), Vec::<String>::new());
    }

    #[test]
    fn indices() {
        let t = "a🙂é";
        assert_eq!((byte_index(t, 3), utf16_index(t, 5), byte_index(t, 99)), (5, 3, 7));
    }
}

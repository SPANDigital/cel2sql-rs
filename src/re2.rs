//! Whether a pattern compiles as RE2.
//!
//! A CEL pattern is RE2, and the conformance suite asks that a pattern that
//! does not compile as RE2 be refused on every dialect, whatever its engine
//! (SPEC.md, "Regular expression safety", rule 9): Go's `regexp/syntax`,
//! which parses with the `syntax.Perl` flags. [`re2_syntax_error`] is a port
//! of that parser's checks, as Python's `pycel2sql._re2` and Java's
//! `Re2Syntax` port them: it reads the pattern as `regexp/syntax.Parse` does
//! and reports the first error it would report, without building the
//! program. What RE2 does not have is then refused: a backreference (`\1`; a
//! single digit after a backslash is no octal escape), lookaround and atomic
//! groups (`(?=`, `(?<=`, `(?>`, ...), conditionals and comments (`(?(`,
//! `(?#`), a possessive or doubled quantifier (`a++`, `a**`), an escape RE2
//! does not know (`\Z`, `\G`, `\k<n>`, `\C`), an unknown Unicode class or
//! POSIX class name, a count above 1000, and unbalanced parentheses or
//! brackets. A `[` in a bracket expression is a member, as in RE2:
//! `([a[b]c)]+)+b` ends its set at the first `]` and has an unbalanced `)`.
//!
//! The `regex-syntax` crate is not used: it reads `[` in a bracket
//! expression as a nested class and `&&`, `--` and `~~` as set operations,
//! so `([a[b]c)]+)+b` parses there, and its escapes differ from RE2's.
//!
//! The size and nesting limits of the compiled program (`ErrLarge`,
//! `ErrNestingDepth`) are not checked: the pattern limits of
//! `util::validate_regex_common` (500 characters, nesting depth 10) and its
//! nested-quantifier refusal keep a pattern far below them. The Unicode class
//! names are those of Go 1.27's `unicode` package (categories, scripts and
//! category aliases, matched as `regexp/syntax` matches them, ignoring case,
//! `_`, `-` and spaces).

/// The canonical names (`regexp/syntax` `canonicalName`) `\p{...}` accepts,
/// sorted.
const UNICODE_CLASS_NAMES: &[&str] = &[
    "Adlam",
    "Ahom",
    "Anatolianhieroglyphs",
    "Any",
    "Arabic",
    "Armenian",
    "Ascii",
    "Assigned",
    "Avestan",
    "Balinese",
    "Bamum",
    "Bassavah",
    "Batak",
    "Bengali",
    "Beriaerfe",
    "Bhaiksuki",
    "Bopomofo",
    "Brahmi",
    "Braille",
    "Buginese",
    "Buhid",
    "C",
    "Canadianaboriginal",
    "Carian",
    "Casedletter",
    "Caucasianalbanian",
    "Cc",
    "Cf",
    "Chakma",
    "Cham",
    "Cherokee",
    "Chorasmian",
    "Closepunctuation",
    "Cn",
    "Cntrl",
    "Co",
    "Combiningmark",
    "Common",
    "Connectorpunctuation",
    "Control",
    "Coptic",
    "Cs",
    "Cuneiform",
    "Currencysymbol",
    "Cypriot",
    "Cyprominoan",
    "Cyrillic",
    "Dashpunctuation",
    "Decimalnumber",
    "Deseret",
    "Devanagari",
    "Digit",
    "Divesakuru",
    "Dogra",
    "Duployan",
    "Egyptianhieroglyphs",
    "Elbasan",
    "Elymaic",
    "Enclosingmark",
    "Ethiopic",
    "Finalpunctuation",
    "Format",
    "Garay",
    "Georgian",
    "Glagolitic",
    "Gothic",
    "Grantha",
    "Greek",
    "Gujarati",
    "Gunjalagondi",
    "Gurmukhi",
    "Gurungkhema",
    "Han",
    "Hangul",
    "Hanifirohingya",
    "Hanunoo",
    "Hatran",
    "Hebrew",
    "Hiragana",
    "Imperialaramaic",
    "Inherited",
    "Initialpunctuation",
    "Inscriptionalpahlavi",
    "Inscriptionalparthian",
    "Javanese",
    "Kaithi",
    "Kannada",
    "Katakana",
    "Kawi",
    "Kayahli",
    "Kharoshthi",
    "Khitansmallscript",
    "Khmer",
    "Khojki",
    "Khudawadi",
    "Kiratrai",
    "L",
    "Lao",
    "Latin",
    "Lc",
    "Lepcha",
    "Letter",
    "Letternumber",
    "Limbu",
    "Lineara",
    "Linearb",
    "Lineseparator",
    "Lisu",
    "Ll",
    "Lm",
    "Lo",
    "Lowercaseletter",
    "Lt",
    "Lu",
    "Lycian",
    "Lydian",
    "M",
    "Mahajani",
    "Makasar",
    "Malayalam",
    "Mandaic",
    "Manichaean",
    "Marchen",
    "Mark",
    "Masaramgondi",
    "Mathsymbol",
    "Mc",
    "Me",
    "Medefaidrin",
    "Meeteimayek",
    "Mendekikakui",
    "Meroiticcursive",
    "Meroitichieroglyphs",
    "Miao",
    "Mn",
    "Modi",
    "Modifierletter",
    "Modifiersymbol",
    "Mongolian",
    "Mro",
    "Multani",
    "Myanmar",
    "N",
    "Nabataean",
    "Nagmundari",
    "Nandinagari",
    "Nd",
    "Newa",
    "Newtailue",
    "Nko",
    "Nl",
    "No",
    "Nonspacingmark",
    "Number",
    "Nushu",
    "Nyiakengpuachuehmong",
    "Ogham",
    "Olchiki",
    "Oldhungarian",
    "Olditalic",
    "Oldnortharabian",
    "Oldpermic",
    "Oldpersian",
    "Oldsogdian",
    "Oldsoutharabian",
    "Oldturkic",
    "Olduyghur",
    "Olonal",
    "Openpunctuation",
    "Oriya",
    "Osage",
    "Osmanya",
    "Other",
    "Otherletter",
    "Othernumber",
    "Otherpunctuation",
    "Othersymbol",
    "P",
    "Pahawhhmong",
    "Palmyrene",
    "Paragraphseparator",
    "Paucinhau",
    "Pc",
    "Pd",
    "Pe",
    "Pf",
    "Phagspa",
    "Phoenician",
    "Pi",
    "Po",
    "Privateuse",
    "Ps",
    "Psalterpahlavi",
    "Punct",
    "Punctuation",
    "Rejang",
    "Runic",
    "S",
    "Samaritan",
    "Saurashtra",
    "Sc",
    "Separator",
    "Sharada",
    "Shavian",
    "Siddham",
    "Sidetic",
    "Signwriting",
    "Sinhala",
    "Sk",
    "Sm",
    "So",
    "Sogdian",
    "Sorasompeng",
    "Soyombo",
    "Spaceseparator",
    "Spacingmark",
    "Sundanese",
    "Sunuwar",
    "Surrogate",
    "Sylotinagri",
    "Symbol",
    "Syriac",
    "Tagalog",
    "Tagbanwa",
    "Taile",
    "Taitham",
    "Taiviet",
    "Taiyo",
    "Takri",
    "Tamil",
    "Tangsa",
    "Tangut",
    "Telugu",
    "Thaana",
    "Thai",
    "Tibetan",
    "Tifinagh",
    "Tirhuta",
    "Titlecaseletter",
    "Todhri",
    "Tolongsiki",
    "Toto",
    "Tulutigalari",
    "Ugaritic",
    "Unassigned",
    "Uppercaseletter",
    "Vai",
    "Vithkuqi",
    "Wancho",
    "Warangciti",
    "Yezidi",
    "Yi",
    "Z",
    "Zanabazarsquare",
    "Zl",
    "Zp",
    "Zs",
];

const POSIX_CLASS_NAMES: &[&str] = &[
    "alnum", "alpha", "ascii", "blank", "cntrl", "digit", "graph", "lower", "print", "punct",
    "space", "upper", "word", "xdigit",
];

const MAX_RUNE: u32 = 0x10FFFF;
const MAX_REPEAT: i64 = 1000;

/// A pattern that `regexp/syntax` rejects; the message is its error.
type Fail = String;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    LeftParen,
    VerticalBar,
    Atom,
    Group,
    Star,
    Plus,
    Quest,
    Repeat,
}

/// An item of the parse stack: an expression, or the pseudo-operator `(` or
/// `|`. Only what the checks read is kept: a counted repetition's bounds and
/// the expressions under a node.
#[derive(Debug)]
struct Node {
    op: Op,
    min: i64,
    max: i64,
    subs: Vec<Node>,
}

impl Node {
    fn new(op: Op) -> Node {
        Node {
            op,
            min: 0,
            max: 0,
            subs: Vec::new(),
        }
    }

    fn pseudo(&self) -> bool {
        matches!(self.op, Op::LeftParen | Op::VerticalBar)
    }
}

/// `regexp/syntax` `repeatIsValid`: nested counted repetitions multiply to
/// no more than 1000.
fn repeat_is_valid(node: &Node, mut n: i64) -> bool {
    if node.op == Op::Repeat {
        let mut m = node.max;
        if m == 0 {
            return true;
        }
        if m < 0 {
            m = node.min;
        }
        if m > n {
            return false;
        }
        if m > 0 {
            n /= m;
        }
    }
    node.subs.iter().all(|sub| repeat_is_valid(sub, n))
}

/// `regexp/syntax` `canonicalName`: the first letter upper case, the rest
/// lower case, without `_`, `-` and spaces (ASCII letters only).
fn canonical_name(name: &[char]) -> String {
    let mut out = String::with_capacity(name.len());
    let mut first = true;
    for &c in name {
        if matches!(c, '_' | '-' | ' ') {
            continue;
        }
        if first {
            first = false;
            out.push(c.to_ascii_uppercase());
        } else {
            out.push(c.to_ascii_lowercase());
        }
    }
    out
}

fn unhex(c: char) -> Option<u32> {
    c.to_digit(16)
}

fn is_octal(c: Option<&char>) -> bool {
    matches!(c, Some('0'..='7'))
}

struct Parser {
    s: Vec<char>,
    stack: Vec<Node>,
}

impl Parser {
    fn text(&self, from: usize, to: usize) -> String {
        self.s[from.min(self.s.len())..to.min(self.s.len())]
            .iter()
            .collect()
    }

    fn invalid_escape(&self, i: usize, t: usize) -> Fail {
        format!("invalid escape sequence: {}", self.text(i, t))
    }

    /// The code point of the escape at `s[i]` (a backslash) and the offset
    /// after it (`regexp/syntax` `parseEscape`).
    fn parse_escape(&self, i: usize) -> Result<(u32, usize), Fail> {
        let s = &self.s;
        let n = s.len();
        let mut t = i + 1;
        if t >= n {
            return Err("trailing backslash at end of expression".into());
        }
        let c = s[t];
        t += 1;
        // A single non-zero digit is a backreference, not supported.
        if ('1'..='7').contains(&c) && !is_octal(s.get(t)) {
            return Err(self.invalid_escape(i, t));
        }
        if ('0'..='7').contains(&c) {
            let mut r = c as u32 - '0' as u32;
            for _ in 0..2 {
                if !is_octal(s.get(t)) {
                    break;
                }
                r = r * 8 + (s[t] as u32 - '0' as u32);
                t += 1;
            }
            return Ok((r, t));
        }
        if c == 'x' {
            if t < n {
                let c = s[t];
                t += 1;
                if c == '{' {
                    let mut nhex = 0;
                    let mut r: u32 = 0;
                    loop {
                        if t >= n {
                            return Err(self.invalid_escape(i, t));
                        }
                        let c = s[t];
                        t += 1;
                        if c == '}' {
                            break;
                        }
                        let Some(v) = unhex(c) else {
                            return Err(self.invalid_escape(i, t));
                        };
                        r = r * 16 + v;
                        if r > MAX_RUNE {
                            return Err(self.invalid_escape(i, t));
                        }
                        nhex += 1;
                    }
                    if nhex == 0 {
                        return Err(self.invalid_escape(i, t));
                    }
                    return Ok((r, t));
                }
                let x = unhex(c);
                let mut y = None;
                if t < n {
                    y = unhex(s[t]);
                    t += 1;
                }
                if let (Some(x), Some(y)) = (x, y) {
                    return Ok((x * 16 + y, t));
                }
            }
            return Err(self.invalid_escape(i, t));
        }
        let code = match c {
            'a' => Some(7),
            'f' => Some(12),
            'n' => Some(10),
            'r' => Some(13),
            't' => Some(9),
            'v' => Some(11),
            // An escaped punctuation character is itself.
            c if c.is_ascii() && !c.is_ascii_alphanumeric() => Some(c as u32),
            _ => None,
        };
        code.map(|r| (r, t))
            .ok_or_else(|| self.invalid_escape(i, t))
    }

    /// The offset after the `\p` or `\P` class at `s[i]`, or `None` if there
    /// is none there (`regexp/syntax` `parseUnicodeClass`).
    fn parse_unicode_class(&self, i: usize) -> Result<Option<usize>, Fail> {
        let s = &self.s;
        let n = s.len();
        if n < i + 2 || s[i] != '\\' || !matches!(s[i + 1], 'p' | 'P') {
            return Ok(None);
        }
        let t = i + 2;
        let (mut name, rest) = if s.get(t) == Some(&'{') {
            let Some(end) = (i..n).find(|&k| s[k] == '}') else {
                return Err(format!(
                    "invalid character class range: {}",
                    self.text(i, n)
                ));
            };
            (&s[i + 3..end], end + 1)
        } else {
            (&s[t.min(n)..(t + 1).min(n)], (t + 1).min(n))
        };
        if name.first() == Some(&'^') {
            name = &name[1..];
        }
        if UNICODE_CLASS_NAMES
            .binary_search(&canonical_name(name).as_str())
            .is_err()
        {
            return Err(format!(
                "invalid character class range: {}",
                self.text(i, rest)
            ));
        }
        Ok(Some(rest))
    }

    fn parse_class_char(&self, i: usize, start: usize) -> Result<(u32, usize), Fail> {
        match self.s.get(i) {
            None => Err(format!(
                "missing closing ]: {}",
                self.text(start, self.s.len())
            )),
            Some('\\') => self.parse_escape(i),
            Some(&c) => Ok((c as u32, i + 1)),
        }
    }

    fn is_perl_class(&self, i: usize) -> bool {
        self.s.get(i) == Some(&'\\')
            && matches!(self.s.get(i + 1), Some('d' | 'D' | 's' | 'S' | 'w' | 'W'))
    }

    /// The offset after the bracket expression at `s[start]`
    /// (`regexp/syntax` `parseClass`, Perl mode: `-` is a member anywhere).
    fn parse_class(&self, start: usize) -> Result<usize, Fail> {
        let s = &self.s;
        let n = s.len();
        let mut i = start + 1;
        if s.get(i) == Some(&'^') {
            i += 1;
        }
        let mut first = true;
        while i >= n || s[i] != ']' || first {
            first = false;
            if n > i + 2 && s[i] == '[' && s[i + 1] == ':' {
                if let Some(end) = (i + 2..n - 1).find(|&k| s[k] == ':' && s[k + 1] == ']') {
                    let mut name = &s[i + 2..end];
                    if name.first() == Some(&'^') {
                        name = &name[1..];
                    }
                    let name: String = name.iter().collect();
                    if !POSIX_CLASS_NAMES.contains(&name.as_str()) {
                        return Err(format!(
                            "invalid character class range: {}",
                            self.text(i, end + 2)
                        ));
                    }
                    i = end + 2;
                    continue;
                }
            }
            if i < n {
                if let Some(rest) = self.parse_unicode_class(i)? {
                    i = rest;
                    continue;
                }
            }
            if self.is_perl_class(i) {
                i += 2;
                continue;
            }
            let range_start = i;
            let (lo, next) = self.parse_class_char(i, start)?;
            i = next;
            if n >= i + 2 && s[i] == '-' && s[i + 1] != ']' {
                let (hi, next) = self.parse_class_char(i + 1, start)?;
                i = next;
                if hi < lo {
                    return Err(format!(
                        "invalid character class range: {}",
                        self.text(range_start, i)
                    ));
                }
            }
        }
        Ok(i + 1)
    }

    /// A group that opens with `(?` (`regexp/syntax` `parsePerlFlags`): a
    /// named group, or flags and then `)` or `:`.
    fn parse_perl_flags(&mut self, i: usize) -> Result<usize, Fail> {
        let s = &self.s;
        let n = s.len();
        let t = &s[i..];
        let starts_with_p = t.len() > 4 && t[2] == 'P' && t[3] == '<';
        let starts_with_name = t.len() > 3 && t[2] == '<';
        if starts_with_p || starts_with_name {
            let name_start = if starts_with_p { 4 } else { 3 };
            let Some(end) = t.iter().position(|&c| c == '>') else {
                return Err(format!(
                    "invalid named capture: {}",
                    t.iter().collect::<String>()
                ));
            };
            let name = &t[name_start.min(end)..end];
            if name.is_empty() || !name.iter().all(|&c| c == '_' || c.is_ascii_alphanumeric()) {
                return Err(format!(
                    "invalid named capture: {}",
                    t[..=end].iter().collect::<String>()
                ));
            }
            self.stack.push(Node::new(Op::LeftParen));
            return Ok(i + end + 1);
        }
        let mut j = i + 2;
        let mut negated = false;
        let mut saw_flag = false;
        while j < n {
            let c = s[j];
            j += 1;
            match c {
                'i' | 'm' | 's' | 'U' => saw_flag = true,
                '-' => {
                    if negated {
                        break;
                    }
                    negated = true;
                    saw_flag = false;
                }
                ':' | ')' => {
                    if negated && !saw_flag {
                        break;
                    }
                    if c == ':' {
                        self.stack.push(Node::new(Op::LeftParen));
                    }
                    return Ok(j);
                }
                _ => break,
            }
        }
        Err(format!(
            "invalid or unsupported Perl syntax: {}",
            self.text(i, j)
        ))
    }

    /// Applies a repetition to the expression on top of the stack
    /// (`regexp/syntax` `repeat`); the offset after it, a non-greedy `?`
    /// included.
    fn repeat(
        &mut self,
        op: Op,
        (min, max): (i64, i64),
        before: usize,
        mut after: usize,
        last_repeat: bool,
    ) -> Result<usize, Fail> {
        if self.s.get(after) == Some(&'?') {
            after += 1;
        }
        if last_repeat {
            // Perl does not stack repetitions: a** is an error, and a++ is
            // possessive, which RE2 does not have.
            return Err(format!(
                "invalid nested repetition operator: {}",
                self.text(before, after)
            ));
        }
        if self.stack.last().is_none_or(Node::pseudo) {
            return Err(format!(
                "missing argument to repetition operator: {}",
                self.text(before, after)
            ));
        }
        let sub = self.stack.pop().expect("checked above");
        let node = Node {
            op,
            min,
            max,
            subs: vec![sub],
        };
        let valid = op != Op::Repeat || (min < 2 && max < 2) || repeat_is_valid(&node, MAX_REPEAT);
        self.stack.push(node);
        if !valid {
            return Err(format!(
                "invalid repeat count: {}",
                self.text(before, after)
            ));
        }
        Ok(after)
    }

    /// A decimal number at `s[i]` and the offset after it; `None` if there
    /// is none or it has a leading zero. A number too large is -1.
    fn parse_int(&self, i: usize) -> Option<(i64, usize)> {
        let s = &self.s;
        if !s.get(i)?.is_ascii_digit() {
            return None;
        }
        if s[i] == '0' && s.get(i + 1).is_some_and(char::is_ascii_digit) {
            return None;
        }
        let j = (i..s.len())
            .find(|&k| !s[k].is_ascii_digit())
            .unwrap_or(s.len());
        let mut value: i64 = 0;
        for &c in &s[i..j] {
            if value >= 100_000_000 {
                value = -1;
                break;
            }
            value = value * 10 + i64::from(c as u8 - b'0');
        }
        Some((value, j))
    }

    /// `{n}`, `{n,}` or `{n,m}` at `s[i]`: (min, max, offset after), max -1
    /// for no maximum; `None` if it is no count, and so a literal `{`.
    fn parse_repeat(&self, i: usize) -> Option<(i64, i64, usize)> {
        let s = &self.s;
        let (mut lo, mut j) = self.parse_int(i + 1)?;
        let hi;
        if *s.get(j)? != ',' {
            hi = lo;
        } else {
            j += 1;
            if *s.get(j)? == '}' {
                hi = -1;
            } else {
                let (h, k) = self.parse_int(j)?;
                hi = h;
                j = k;
                if hi < 0 {
                    lo = -1;
                }
            }
        }
        (*s.get(j)? == '}').then_some((lo, hi, j + 1))
    }

    fn close_group(&mut self) -> Result<(), Fail> {
        let mut items = Vec::new();
        while self.stack.last().is_some_and(|x| x.op != Op::LeftParen) {
            items.push(self.stack.pop().expect("checked above"));
        }
        if self.stack.pop().is_none() {
            return Err(format!("unexpected ): {}", self.text(0, self.s.len())));
        }
        let mut group = Node::new(Op::Group);
        group.subs = items.into_iter().filter(|x| !x.pseudo()).collect();
        self.stack.push(group);
        Ok(())
    }

    fn parse_backslash(&mut self, i: usize) -> Result<usize, Fail> {
        let s = &self.s;
        let n = s.len();
        match s.get(i + 1) {
            Some('A' | 'b' | 'B' | 'z') => {
                self.stack.push(Node::new(Op::Atom));
                return Ok(i + 2);
            }
            Some('C') => return Err("invalid escape sequence: \\C".into()),
            Some('Q') => {
                let end = (i + 2..n.saturating_sub(1)).find(|&k| s[k] == '\\' && s[k + 1] == 'E');
                let (literal, next) = match end {
                    Some(end) => (end - (i + 2), end + 2),
                    None => (n - (i + 2), n),
                };
                self.stack.extend((0..literal).map(|_| Node::new(Op::Atom)));
                return Ok(next);
            }
            _ => {}
        }
        if let Some(rest) = self.parse_unicode_class(i)? {
            self.stack.push(Node::new(Op::Atom));
            return Ok(rest);
        }
        if self.is_perl_class(i) {
            self.stack.push(Node::new(Op::Atom));
            return Ok(i + 2);
        }
        let (_, rest) = self.parse_escape(i)?;
        self.stack.push(Node::new(Op::Atom));
        Ok(rest)
    }

    fn parse(&mut self) -> Result<(), Fail> {
        let n = self.s.len();
        let mut i = 0;
        let mut last_repeat = false;
        while i < n {
            let mut repeat = false;
            match self.s[i] {
                '(' => {
                    if self.s.get(i + 1) == Some(&'?') {
                        i = self.parse_perl_flags(i)?;
                    } else {
                        self.stack.push(Node::new(Op::LeftParen));
                        i += 1;
                    }
                }
                '|' => {
                    self.stack.push(Node::new(Op::VerticalBar));
                    i += 1;
                }
                ')' => {
                    self.close_group()?;
                    i += 1;
                }
                '[' => {
                    i = self.parse_class(i)?;
                    self.stack.push(Node::new(Op::Atom));
                }
                c @ ('*' | '+' | '?') => {
                    let op = match c {
                        '*' => Op::Star,
                        '+' => Op::Plus,
                        _ => Op::Quest,
                    };
                    i = self.repeat(op, (0, 0), i, i + 1, last_repeat)?;
                    repeat = true;
                }
                '{' => match self.parse_repeat(i) {
                    None => {
                        self.stack.push(Node::new(Op::Atom));
                        i += 1;
                    }
                    Some((lo, hi, after)) => {
                        if !(0..=MAX_REPEAT).contains(&lo)
                            || hi > MAX_REPEAT
                            || (hi >= 0 && lo > hi)
                        {
                            return Err(format!("invalid repeat count: {}", self.text(i, after)));
                        }
                        i = self.repeat(Op::Repeat, (lo, hi), i, after, last_repeat)?;
                        repeat = true;
                    }
                },
                '\\' => i = self.parse_backslash(i)?,
                _ => {
                    self.stack.push(Node::new(Op::Atom));
                    i += 1;
                }
            }
            last_repeat = repeat;
        }
        if self.stack.iter().any(|x| x.op == Op::LeftParen) {
            return Err(format!("missing closing ): {}", self.text(0, n)));
        }
        Ok(())
    }
}

/// The error Go's `regexp/syntax` reports for `pattern` parsed with the Perl
/// flags (RE2's syntax), or `None` if it compiles.
pub(crate) fn re2_syntax_error(pattern: &str) -> Option<String> {
    let mut parser = Parser {
        s: pattern.chars().collect(),
        stack: Vec::new(),
    };
    parser.parse().err()
}

#[cfg(test)]
mod tests {
    use super::re2_syntax_error;

    /// Patterns Go's regexp/syntax compiles (Python's tests/test_re2_syntax.py,
    /// each checked against Go 1.27).
    const RE2: &[&str] = &[
        r"abc",
        r"(?i)abc",
        r"(?:ab)+",
        r"(?P<n>a)",
        r"(?<n>a)",
        r"(?)a",
        r"(?i-s:a)",
        r"a*?b+?c??",
        r"a{2}b{2,}c{2,5}?",
        r"a{,2}", // not a count: a literal {
        r"a{1000}",
        r"\d\D\s\S\w\W\b\B\A\z",
        r"\pL\p{Greek}\p{greek}\p{Old_Italic}\p{^L}\PL\p{Letter}\p{Any}",
        r"[a-z]",
        r"[]a]",
        r"[^]a]",
        r"[a-]",
        r"[-a]",
        r"[[:alpha:][:^digit:]]",
        r"[a[b]", // a [ in a bracket expression is a member
        r"[\d\pL\x41-\x{5A}]",
        r"\x41\x{1F600}\101\0\12", // \12 is an octal escape in RE2
        r"\.\_\-\[\]\{\}",
        r"\a\f\n\r\t\v",
        r"\Q(+\E",
        r"^*",
        r"()*",
        r"a|",
        r"|a",
    ];

    /// Patterns it does not, with a fragment of the error.
    const NOT_RE2: &[(&str, &str)] = &[
        (r"(a)\1", "invalid escape"), // a backreference
        (r"\8", "invalid escape"),
        (r"\k<n>", "invalid escape"),
        (r"\Z", "invalid escape"),
        (r"\G", "invalid escape"),
        (r"\C", "invalid escape"),
        (r"\e", "invalid escape"),
        (r"\é", "invalid escape"),
        (r"\x4", "invalid escape"),
        (r"\x{}", "invalid escape"),
        (r"\x{110000}", "invalid escape"),
        (r"a\\\", "trailing backslash"),
        (r"(?=a)", "Perl syntax"),
        (r"(?!a)", "Perl syntax"),
        (r"(?<=a)b", "named capture"),
        (r"(?<!a)b", "named capture"),
        (r"(?>a)", "Perl syntax"),
        (r"(?(1)a|b)", "Perl syntax"),
        (r"(?#c)", "Perl syntax"),
        (r"(?x)a", "Perl syntax"),
        (r"(?i-)a", "Perl syntax"),
        (r"(?P<>a)", "named capture"),
        (r"(?P<n-1>a)", "named capture"),
        (r"(?P=n)", "Perl syntax"),
        (r"a++", "nested repetition"),
        (r"a*+", "nested repetition"),
        (r"a**", "nested repetition"),
        (r"a{2}{3}", "nested repetition"),
        (r"*a", "missing argument"),
        (r"(*a)", "missing argument"),
        (r"a|*", "missing argument"),
        (r"(?i)*", "missing argument"),
        (r"a{1001}", "invalid repeat count"),
        (r"a{3,2}", "invalid repeat count"),
        (r"(a{30}){40}", "invalid repeat count"),
        (r"([a[b]c)]+)+b", "unexpected )"),
        (r"a)", "unexpected )"),
        (r"(a", "missing closing )"),
        (r"[a", "missing closing ]"),
        (r"[]", "missing closing ]"),
        (r"[z-a]", "character class range"),
        (r"[a-\d]", "invalid escape"),
        (r"[[:foo:]]", "character class range"),
        (r"[[:a]b:]", "character class range"),
        (r"\p{Foo}", "character class range"),
        (r"\p{Greek", "character class range"),
        (r"\p", "character class range"),
    ];

    #[test]
    fn re2_patterns_compile() {
        for p in RE2 {
            assert_eq!(re2_syntax_error(p), None, "{p}");
        }
    }

    #[test]
    fn other_patterns_do_not() {
        for (p, reason) in NOT_RE2 {
            let error = re2_syntax_error(p).unwrap_or_else(|| panic!("{p} compiled"));
            assert!(error.contains(reason), "{p}: {error}");
        }
    }
}

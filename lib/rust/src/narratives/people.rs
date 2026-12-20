//! People in narrative texts: each identity (a name-and-address pair after
//! the repository's `.mailmap`, a bare address, an `@author` argument or an
//! @handle) becomes `[person:<id>]`, the id a hash salted per repository. No
//! name or address is stored, and nothing maps an id back to a person.

use super::kinds::has_marker;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

/// The repository's salt: the lowest of its root commits' ids.
pub(crate) struct Salt(String);

/// The salt of a repository whose root commits are `roots`; None with none.
pub(crate) fn salt(roots: &[String]) -> Option<Salt> {
    roots.iter().min().map(|r| Salt(r.clone()))
}

/// A person's id: the first 16 hex digits of `sha256(salt ‖ 0 ‖ name ‖ 0 ‖
/// address)`, the name trimmed, the address trimmed and lower-cased.
pub(crate) fn person_id(salt: &Salt, name: &str, address: &str) -> String {
    let mut h = Sha256::new();
    h.update(salt.0.as_bytes());
    h.update([0]);
    h.update(name.trim().as_bytes());
    h.update([0]);
    h.update(address.trim().to_lowercase().as_bytes());
    h.finalize().iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// One `.mailmap` line: the proper name and address an identity maps to,
/// and the identity it matches (its address; its name too when given).
struct Entry {
    proper_name: Option<String>,
    proper_address: Option<String>,
    name: Option<String>,
    address: String,
}

/// A repository's `.mailmap`, read as git reads it.
pub(crate) struct Mailmap {
    entries: Vec<Entry>,
}

impl Mailmap {
    /// The four forms (`Proper <addr>`, `<proper> <addr>`, `Proper <proper>
    /// <addr>`, `Proper <proper> Name <addr>`), read as git reads them: an
    /// address is what lies between a `<` and the first `>` after it, the
    /// first address is never empty, and anything after the second is
    /// ignored; `#` starts a comment line.
    pub fn parse(text: &str) -> Mailmap {
        let mut entries = Vec::new();
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
            let mut parts = Vec::new();
            let mut rest = line;
            while let Some(lt) = rest.find('<') {
                let Some(len) = rest[lt + 1..].find('>') else { break };
                parts.push((rest[..lt].trim(), rest[lt + 1..lt + 1 + len].trim()));
                rest = &rest[lt + 2 + len..];
            }
            let given = |s: &str| (!s.is_empty()).then(|| s.to_string());
            match parts[..] {
                [] | [(_, ""), ..] => {}
                [(name, address)] => entries.push(Entry { proper_name: given(name), proper_address: None, name: None, address: address.to_string() }),
                [(proper, proper_address), (name, address), ..] => entries.push(Entry {
                    proper_name: given(proper),
                    proper_address: given(proper_address),
                    name: given(name),
                    address: address.to_string(),
                }),
            }
        }
        Mailmap { entries }
    }

    /// The proper name and address of an identity: an entry for its address
    /// (without case) and its name (without case), else one for its address
    /// alone; the later line wins. Otherwise the identity as given.
    pub fn map(&self, name: &str, address: &str) -> (String, String) {
        let same = |a: &str, b: &str| a.to_lowercase() == b.to_lowercase();
        let for_address = || self.entries.iter().rev().filter(|e| same(&e.address, address));
        let entry = for_address()
            .find(|e| e.name.as_deref().is_some_and(|n| same(n, name)))
            .or_else(|| for_address().find(|e| e.name.is_none()));
        match entry {
            Some(e) => (
                e.proper_name.clone().unwrap_or_else(|| name.to_string()),
                e.proper_address.clone().unwrap_or_else(|| address.to_string()),
            ),
            None => (name.to_string(), address.to_string()),
        }
    }
}

/// `text` with every identity replaced by `[person:<id>]`, and the ids it
/// names. On a copyright line the holders stay as written and an address
/// becomes `<email>`, joined to no id.
pub(crate) fn tokenize(text: &str, salt: &Salt, mailmap: &Mailmap, decorators: &BTreeSet<String>) -> (String, BTreeSet<String>) {
    let mut ids = BTreeSet::new();
    let lines: Vec<String> = text.split('\n').map(|line| tokenize_line(line, salt, mailmap, decorators, &mut ids)).collect();
    (lines.join("\n"), ids)
}

fn token(id: String, ids: &mut BTreeSet<String>) -> String {
    let t = format!("[person:{id}]");
    ids.insert(id);
    t
}

fn tokenize_line(line: &str, salt: &Salt, mailmap: &Mailmap, decorators: &BTreeSet<String>, ids: &mut BTreeSet<String>) -> String {
    let copyright = has_marker(line, "Copyright") || has_marker(line, "SPDX-FileCopyrightText");
    let line = addresses_replaced(line, copyright, salt, mailmap, ids);
    if copyright {
        return line;
    }
    handles_replaced(&author_replaced(&line, salt, ids), salt, decorators, ids)
}

/// Each `Name <address>` and each bare address replaced: by its token, or on
/// a copyright line by `<email>`.
fn addresses_replaced(line: &str, copyright: bool, salt: &Salt, mailmap: &Mailmap, ids: &mut BTreeSet<String>) -> String {
    let mut out = String::with_capacity(line.len());
    let mut last = 0;
    for (start, end) in addresses(line) {
        let address = &line[start..end];
        let bracketed = line[..start].ends_with('<') && line[end..].starts_with('>');
        let (from, to) = if bracketed { (start - 1, end + 1) } else { (start, end) };
        if copyright {
            out.push_str(&line[last..from]);
            out.push_str(crate::ontology::redact::PLACEHOLDER);
        } else if bracketed {
            let (name_start, name) = name_before(line, last, from);
            let (name, address) = mailmap.map(name, address);
            out.push_str(&line[last..name_start]);
            out.push_str(&token(person_id(salt, &name, &address), ids));
        } else {
            let (_, address) = mailmap.map("", address);
            out.push_str(&line[last..from]);
            out.push_str(&token(person_id(salt, "", &address), ids));
        }
        last = to;
    }
    out.push_str(&line[last..]);
    out
}

/// The name before the `<` at `lt`, not before `floor`: a quoted string, or
/// the run of words (word characters, spaces, `.`, `'`, `-`, `_`); a word
/// right after `@` is a tag or handle (`@author`), not part of it. Where the
/// replacement starts, and the name trimmed.
fn name_before(line: &str, floor: usize, lt: usize) -> (usize, &str) {
    let seg = line[floor..lt].trim_end();
    if let Some(q) = seg.strip_suffix('"').and_then(|inner| inner.rfind('"')) {
        return (floor + q, seg[q + 1..seg.len() - 1].trim());
    }
    let in_name = |c: char| c.is_alphanumeric() || matches!(c, ' ' | '.' | '\'' | '-' | '_');
    let mut start = seg.rfind(|c: char| !in_name(c)).map_or(0, |i| i + seg[i..].chars().next().map_or(1, char::len_utf8));
    if seg[..start].ends_with('@') {
        start += seg[start..].find(' ').unwrap_or(seg.len() - start);
    }
    let name = seg[start..].trim();
    if name.is_empty() {
        return (lt, name);
    }
    (floor + start + (seg[start..].len() - seg[start..].trim_start().len()), name)
}

/// The email addresses of `line`, as the graph's redaction finds them.
fn addresses(line: &str) -> Vec<(usize, usize)> {
    let local = |c: char| c.is_alphanumeric() || matches!(c, '.' | '_' | '%' | '+' | '-');
    let domain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-');
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(i) = line[from..].find('@') {
        let at = from + i;
        let before = &line[from..at];
        let start = before.rfind(|c: char| !local(c)).map_or(from, |i| from + i + before[i..].chars().next().map_or(1, char::len_utf8));
        let after = &line[at + 1..];
        let run = after.find(|c: char| !domain(c)).unwrap_or(after.len());
        let host = after[..run].trim_end_matches(['.', '-']);
        let tld_ok = host.rsplit_once('.').is_some_and(|(h, tld)| {
            !h.is_empty() && !h.starts_with('.') && !h.contains("..") && tld.len() >= 2 && tld.chars().all(|c| c.is_ascii_alphabetic())
        });
        if start < at && tld_ok {
            out.push((start, at + 1 + host.len()));
            from = at + 1 + host.len();
        } else {
            from = at + 1;
        }
    }
    out
}

/// An `@author` tag's argument (the rest of its line) replaced by its token,
/// unless it already holds one.
fn author_replaced(line: &str, salt: &Salt, ids: &mut BTreeSet<String>) -> String {
    const TAG: &str = "@author";
    let at = line.match_indices(TAG).map(|(i, _)| i).find(|&i| {
        line[..i].chars().next_back().is_none_or(char::is_whitespace) && line[i + TAG.len()..].chars().next().is_none_or(char::is_whitespace)
    });
    let Some(at) = at else { return line.to_string() };
    let arg = line[at + TAG.len()..].trim();
    if arg.is_empty() || arg.contains("[person:") {
        return line.to_string();
    }
    let lead = line[at + TAG.len()..].len() - line[at + TAG.len()..].trim_start().len();
    let start = at + TAG.len() + lead;
    format!("{}{}{}", &line[..start], token(person_id(salt, arg, ""), ids), &line[start + arg.len()..])
}

/// Words an `@` makes a command, a tag, an annotation or a directive of a
/// documentation tool or a language, never a person, wherever they stand:
/// JSDoc, TSDoc, Javadoc and Java's own annotations, Doxygen, Python's
/// standard decorators, JSON Schema annotations written in JSDoc,
/// Objective-C directives, CSS at-rules, and generated-code and lint markers.
/// Lower case and sorted; a handle is looked up lower-cased.
const NOT_PEOPLE: &[&str] = &[
    "a", "abstract", "abstractclassmethod", "abstractmethod", "abstractproperty", "abstractstaticmethod", "access",
    "addtogroup", "alias", "alpha", "anchor", "arg", "argument", "async", "asynccontextmanager", "attention",
    "augments", "author", "autoreleasepool", "available", "b", "beta", "borrows", "brief", "bug", "c", "cache",
    "callback", "callergraph", "callgraph", "catch", "charset", "cite", "class", "classdesc", "classmethod",
    "code", "cond", "const", "constant", "constructor", "constructs", "container", "contentencoding",
    "contentmediatype", "contextmanager", "copybrief", "copydetails", "copydoc", "copyright", "dataclass", "date",
    "decorator", "def", "default", "defaultvalue", "defgroup", "deprecated", "desc", "description", "details",
    "dir", "discriminator", "docroot", "dot", "dynamic", "e", "else", "elseif", "em", "emits", "encode", "end",
    "endcode", "endcond", "endif", "endlink", "endverbatim", "enum", "event", "eventproperty", "example",
    "examples", "exception", "exclusivemaximum", "exclusiveminimum", "expectedfailure", "experimental", "exports",
    "extends", "external", "f", "file", "fileoverview", "final", "finally", "fires", "fixture", "flow", "fn",
    "font-face", "format", "func", "function", "functionalinterface", "generated", "generator", "global",
    "headerfile", "hidden", "hideconstructor", "hideinitializer", "host", "htmlinclude", "htmlonly", "if", "ifnot",
    "ignore", "image", "implementation", "implements", "import", "include", "includelineno", "index", "ingroup",
    "inheritdoc", "inner", "instance", "interface", "internal", "invariant", "jsx", "keyframes", "kind", "label",
    "layer", "lends", "li", "license", "line", "link", "linkcode", "linkplain", "lint-ignore", "listens",
    "literal", "mainpage", "maximum", "maxitems", "maxlength", "maxproperties", "media", "member", "memberof",
    "method", "minimum", "minitems", "minlength", "minproperties", "mixes", "mixin", "module", "multipleof", "n",
    "name", "namespace", "nocommit", "noflow", "noformat", "nolint", "nosubgrouping", "note", "nullable",
    "optional", "overload", "override", "overview", "p", "package", "packagedocumentation", "page", "par",
    "paragraph", "param", "patch", "pattern", "post", "pre", "preserve", "private", "privateremarks",
    "privatesection", "prop", "property", "protected", "protectedsection", "protocol", "public", "publicsection",
    "pure", "readonly", "ref", "refitem", "related", "relatedalso", "relates", "relatesalso", "remark", "remarks",
    "required", "requires", "result", "return", "returns", "retval", "rtfonly", "sa", "safevarargs", "sealed",
    "section", "see", "selector", "serial", "serialdata", "serialfield", "short", "showinitializer", "since",
    "singledispatch", "singledispatchmethod", "skip", "skipif", "skipline", "skipunless", "snippet", "static",
    "staticmethod", "struct", "subpage", "subsection", "subsubsection", "summary", "supports", "suppresswarnings",
    "synchronized", "synthesize", "systemproperty", "test", "this", "throw", "throws", "title", "todo", "tparam",
    "try", "ts-check", "ts-expect-error", "ts-ignore", "ts-nocheck", "tutorial", "type", "typedef", "typeparam",
    "union", "unique", "uniqueitems", "until", "value", "var", "variation", "verbatim", "version", "virtual",
    "warning", "weakgroup", "wraps", "xmlonly", "xrefitem", "yield", "yields",
];

/// Each @handle replaced by its token where a person is meant: `@` and 1 to
/// 39 of `[A-Za-z0-9-]`, the first a letter or digit, not digits alone, with
/// no word character right after (else it is part of an identifier); not
/// starting the line; after whitespace, `(`, `[`, `<`, `,` or a quote that
/// opens, never after one that ends a literal (`"hello"@en`, a language tag)
/// or after anything else (`+@all`, `(a@b)@c`, `:@YES`); not before `(`, `/`,
/// `[`, `=`, or `.` and a word character (a call, a path or a member); not
/// in a backtick span; and not a word of `NOT_PEOPLE` (`@ref`, `@param`,
/// `@staticmethod`), a name the code applies as a decorator (`decorators`,
/// lower-cased), nor the `@author` tag.
fn handles_replaced(line: &str, salt: &Salt, decorators: &BTreeSet<String>, ids: &mut BTreeSet<String>) -> String {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut out = String::with_capacity(line.len());
    let mut last = 0;
    for (at, _) in line.match_indices('@') {
        let run = line[at + 1..].find(|c: char| !(c.is_ascii_alphanumeric() || c == '-')).unwrap_or(line.len() - at - 1);
        let handle = &line[at + 1..at + 1 + run];
        let after = &line[at + 1 + run..];
        let before = line[..at].chars().next_back();
        let mut back = line[..at].chars().rev();
        let closes = matches!(back.next(), Some('"' | '\'')) && back.next().is_some_and(|c| !c.is_whitespace());
        let person = (1..=39).contains(&run)
            && !closes
            && handle.starts_with(|c: char| c.is_ascii_alphanumeric())
            && !handle.bytes().all(|b| b.is_ascii_digit())
            && !after.starts_with(is_word)
            && handle != "author"
            && !line[..at].trim().is_empty()
            && before.is_some_and(|c| c.is_whitespace() || matches!(c, '(' | '[' | '<' | ',' | '"' | '\''))
            && !after.starts_with(['(', '/', '[', '='])
            && !(after.starts_with('.') && after[1..].chars().next().is_some_and(is_word))
            && line[..at].matches('`').count().is_multiple_of(2)
            && {
                let word = handle.to_ascii_lowercase();
                NOT_PEOPLE.binary_search(&word.as_str()).is_err() && !decorators.contains(&word)
            };
        if person {
            out.push_str(&line[last..at]);
            out.push_str(&token(person_id(salt, "", &format!("@{}", handle.to_lowercase())), ids));
            last = at + 1 + run;
        }
    }
    out.push_str(&line[last..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn none() -> Mailmap {
        Mailmap::parse("")
    }

    #[test]
    fn the_same_pair_gives_the_same_id_and_two_pairs_two() {
        let s = Salt("ab".into());
        assert_eq!(person_id(&s, " Jane Doe ", "Jane@X.org"), person_id(&s, "Jane Doe", "jane@x.org"));
        assert_ne!(person_id(&s, "Jane Doe", "jane@x.org"), person_id(&s, "Jane", "jane@x.org"));
        assert_eq!(person_id(&s, "Jane Doe", "jane@x.org").len(), 16);
        assert_ne!(person_id(&s, "Jane Doe", "jane@x.org"), person_id(&Salt("cd".into()), "Jane Doe", "jane@x.org"), "another repository, another id");
        assert_ne!(person_id(&s, "ab", ""), person_id(&s, "a", "b"), "the parts are kept apart");
    }

    #[test]
    fn the_id_is_the_salted_hash_of_the_pair() {
        use sha2::{Digest, Sha256};
        let want: String = Sha256::digest(b"ab\0Jane Doe\0jane@x.org").iter().take(8).map(|b| format!("{b:02x}")).collect();
        assert_eq!(person_id(&Salt("ab".into()), "Jane Doe", "jane@x.org"), want);
    }

    #[test]
    fn the_salt_is_the_lowest_root() {
        assert_eq!(salt(&["b".into(), "a".into()]).unwrap().0, "a");
        assert!(salt(&[]).is_none());
    }

    #[test]
    fn identities_become_tokens_and_nothing_of_them_remains() {
        let s = Salt("ab".into());
        let (t, ids) = tokenize("Signed-off-by: Jane Doe <jane@x.org>\nmail bob@y.io, thanks @octo-cat\n@author Ann Lee", &s, &none(), &BTreeSet::new());
        assert!(t.starts_with("Signed-off-by: [person:"), "{t}");
        for gone in ["Jane", "jane@", "bob@", "octo-cat", "Ann Lee"] {
            assert!(!t.contains(gone), "{gone} in {t}");
        }
        assert_eq!(ids.len(), 4);
        let jane = person_id(&s, "Jane Doe", "jane@x.org");
        let bob = person_id(&s, "", "bob@y.io");
        let octo = person_id(&s, "", "@octo-cat");
        let ann = person_id(&s, "Ann Lee", "");
        assert_eq!(t, format!("Signed-off-by: [person:{jane}]\nmail [person:{bob}], thanks [person:{octo}]\n@author [person:{ann}]"));
        assert_eq!(ids, [jane, bob, octo, ann].into_iter().collect());
    }

    #[test]
    fn a_name_is_the_words_before_its_address_from_the_nearest_boundary() {
        let s = Salt("ab".into());
        let id = |name: &str, address: &str| format!("[person:{}]", person_id(&s, name, address));
        let tok = |t: &str| tokenize(t, &s, &none(), &BTreeSet::new()).0;
        assert_eq!(tok("(Jane Doe <j@x.org>)"), format!("({})", id("Jane Doe", "j@x.org")));
        assert_eq!(tok("by \"Jane Doe\" <j@x.org>"), format!("by {}", id("Jane Doe", "j@x.org")), "a quoted name");
        assert_eq!(tok("Cc: A <a@x.org>, B <b@x.org>"), format!("Cc: {}, {}", id("A", "a@x.org"), id("B", "b@x.org")));
        assert_eq!(tok("Cc: A <a@x.org>; B <b@x.org>"), format!("Cc: {}; {}", id("A", "a@x.org"), id("B", "b@x.org")), "a name is words: ; ends it");
        assert_eq!(tok("mail: <j@x.org>"), format!("mail: {}", id("", "j@x.org")), "the space before an unnamed address stays");
        assert_eq!(tok("By J. O'Brien-Smith <j@x.org>"), id("By J. O'Brien-Smith", "j@x.org"), "a name runs to the line's start");
        assert_eq!(tok("<j@x.org>"), id("", "j@x.org"), "an address in brackets with no name");
        assert_eq!(tok("[J <j@x.org>]"), format!("[{}]", id("J", "j@x.org")));
    }

    #[test]
    fn decorators_tags_and_code_are_not_people() {
        let s = Salt("ab".into());
        for keep in [
            "@dataclass\nclass A",
            "@param x the x",
            "see {@link Foo}",
            "git@host",
            "use `@x` here",
            "a.b@c",
            "call @f(x)",
            "obj@ attr",
            "  @Override",
            "path/@scope/pkg",
            "see @foo.bar",
            "x = `a @b c`",
            "@",
            &format!("hi @{}", "a".repeat(40)),
            "see @support_torch_compile here",
            "an @-mention",
            "a @naïve word",
            "a tagged literal \"hello\"@en here",
            "or 'hallo'@de-AT, too",
        ] {
            assert_eq!(tokenize(keep, &s, &none(), &BTreeSet::new()).0, keep, "{keep}");
        }
        let (t, ids) = tokenize("ask @octo-cat256.", &s, &none(), &BTreeSet::new());
        assert_eq!(t, format!("ask [person:{}].", person_id(&s, "", "@octo-cat256")), "a sentence's full stop is not part of a handle");
        assert_eq!(ids.len(), 1);
        assert_eq!(tokenize("cc @Octo", &s, &none(), &BTreeSet::new()).0, tokenize("cc @octo", &s, &none(), &BTreeSet::new()).0, "a handle is case-blind");
        assert_eq!(tokenize("TODO(@hubot7): x", &s, &none(), &BTreeSet::new()).0, format!("TODO([person:{}]): x", person_id(&s, "", "@hubot7")));
        assert_eq!(tokenize("say \"@octo\"", &s, &none(), &BTreeSet::new()).0, format!("say \"[person:{}]\"", person_id(&s, "", "@octo")), "a quote that opens is no literal's end");
    }

    /// Found on the corpora, each hashed as a person before: a doc command or
    /// a decorator written mid-line, a handle after an operator or a colon,
    /// one a path or a member follows, and a number.
    #[test]
    fn doc_commands_operators_paths_and_numbers_are_not_people() {
        let s = Salt("ab".into());
        for keep in [
            "the families: 1. @ref XXH32_family",
            "| XXH3_64bits() | @b AVX2 | 64 |",
            "forces @p var into a register",
            "When @c WEBVIEW_API is not defined",
            "The name of the thing. @minLength 1",
            "< @private Bit 5 of EBX",
            "through the function due to its @staticmethod forward",
            "Case A: It is a @property",
            "inside a @generated file",
            "it's not the case  # @lint-ignore",
            "fix this @TODO later",
            "When +@all or allcommands is given",
            "the +@all or -@all rule",
            "rand [0,1) -> (a@b)@c has elements",
            "setValue:@YES forKey:@\"x\"",
            "Global SKIP (from @torch._dynamo.skip",
            "xs: ~2px @16px/rem",
            "install @types/node first",
            "see @x[0] and @y=1",
            "copies (e.g. @1, @2) into a wrapper",
            "base + @3",
        ] {
            assert_eq!(tokenize(keep, &s, &none(), &BTreeSet::new()).0, keep, "{keep}");
        }
        let id = |h: &str| format!("[person:{}]", person_id(&s, "", h));
        assert_eq!(tokenize("cc @octo, [@hubot7] <@ann-b>,@zed9", &s, &none(), &BTreeSet::new()).0, format!("cc {}, [{}] <{}>,{}", id("@octo"), id("@hubot7"), id("@ann-b"), id("@zed9")), "after a space, an opening bracket or a comma, a handle is a person");
    }

    /// A name the code applies as a decorator is no person, whatever its
    /// case; with no such name, the same word is a handle.
    #[test]
    fn a_decorator_the_code_applies_is_no_person() {
        let s = Salt("ab".into());
        let decorators: BTreeSet<String> = ["onlycuda", "dtypes"].map(String::from).into();
        for keep in ["tests decorated with @onlyCUDA.", "don't use @dtypes decorator"] {
            assert_eq!(tokenize(keep, &s, &none(), &decorators).0, keep, "{keep}");
        }
        assert_eq!(tokenize("cc @octo", &s, &none(), &decorators).0, format!("cc [person:{}]", person_id(&s, "", "@octo")));
        assert_ne!(tokenize("decorated with @onlyCUDA", &s, &none(), &BTreeSet::new()).0, "decorated with @onlyCUDA", "no such decorator: a handle");
    }

    /// The vocabulary is sorted and lower case, as the lookup needs.
    #[test]
    fn the_vocabulary_is_sorted_and_lower_case() {
        assert!(NOT_PEOPLE.windows(2).all(|w| w[0] < w[1]), "sorted, no duplicates");
        assert!(NOT_PEOPLE.iter().all(|w| *w == w.to_lowercase() && w.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')), "lower case, as a handle is read");
    }

    #[test]
    fn the_mailmap_joins_an_old_address_to_the_proper_one() {
        let s = Salt("ab".into());
        let m = Mailmap::parse("Jane Doe <jane@new.org> <jane@old.org>\n");
        assert_eq!(tokenize("Jane <jane@old.org>", &s, &m, &BTreeSet::new()).0, tokenize("Jane Doe <jane@new.org>", &s, &m, &BTreeSet::new()).0);
    }

    #[test]
    fn the_mailmap_reads_its_four_forms() {
        let m = Mailmap::parse(
            "# a comment\n\
             Proper One <one@x.org>\n\
             <two@new.org> <two@old.org>\n\
             Proper Three <three@new.org> <three@old.org> # trailing comment\n\
             Proper Four <four@new.org> Old Four <four@old.org>\n\
             \n",
        );
        let map = |n: &str, a: &str| m.map(n, a);
        let pair = |n: &str, a: &str| (n.to_string(), a.to_string());
        assert_eq!(map("one", "ONE@x.org"), pair("Proper One", "ONE@x.org"), "a name for an address, matched without case");
        assert_eq!(map("Two", "two@old.org"), pair("Two", "two@new.org"));
        assert_eq!(map("Three", "three@old.org"), pair("Proper Three", "three@new.org"));
        assert_eq!(map("old four", "four@old.org"), pair("Proper Four", "four@new.org"), "a name and address, both matched without case");
        assert_eq!(map("Someone Else", "four@old.org"), pair("Someone Else", "four@old.org"), "the entry's name must match too");
        assert_eq!(map("Nobody", "nobody@x.org"), pair("Nobody", "nobody@x.org"));
        let s = Salt("ab".into());
        assert_eq!(tokenize("mail two@old.org", &s, &m, &BTreeSet::new()).0, format!("mail [person:{}]", person_id(&s, "", "two@new.org")), "a bare address is mailmapped, its name kept empty");
    }

    #[test]
    fn a_mailmap_line_reads_as_git_reads_it() {
        let m = Mailmap::parse(
            "Jane > Doe <jane@x.org>\n\
             no address here\n\
             Unclosed <open@x.org\n\
             Empty <>\n\
             Kept <kept@new.org> Old <kept@old.org\n",
        );
        let pair = |n: &str, a: &str| (n.to_string(), a.to_string());
        assert_eq!(m.map("j", "jane@x.org"), pair("Jane > Doe", "jane@x.org"), "a '>' before the '<' is part of the name");
        assert_eq!(m.map("x", ""), pair("x", ""), "an empty first address is no entry");
        assert_eq!(m.map("x", "open@x.org"), pair("x", "open@x.org"), "an address never closed is no entry");
        assert_eq!(m.map("x", "kept@new.org"), pair("Kept", "kept@new.org"), "an unclosed second address leaves the first form");
        assert_eq!(m.entries.len(), 2, "the line without an address and the empty one add nothing");
    }

    #[test]
    fn copyright_holders_stay_as_written() {
        let s = Salt("ab".into());
        assert_eq!(tokenize("Copyright 2024 Jane Doe", &s, &none(), &BTreeSet::new()).0, "Copyright 2024 Jane Doe");
        let (t, ids) = tokenize("Copyright 2024 Jane Doe <jane@x.org> and @octo\nthanks @octo", &s, &none(), &BTreeSet::new());
        assert_eq!(t, format!("Copyright 2024 Jane Doe <email> and @octo\nthanks [person:{}]", person_id(&s, "", "@octo")), "the holder stays; an address never does, and joins no id");
        assert_eq!(ids.len(), 1);
        assert_eq!(tokenize("SPDX-FileCopyrightText: 2024 Jane <j@x.org>", &s, &none(), &BTreeSet::new()).0, "SPDX-FileCopyrightText: 2024 Jane <email>");
    }

    #[test]
    fn an_author_already_a_token_is_not_hashed_again() {
        let s = Salt("ab".into());
        let (t, ids) = tokenize("@author Ann Lee <ann@x.org>", &s, &none(), &BTreeSet::new());
        assert_eq!(t, format!("@author [person:{}]", person_id(&s, "Ann Lee", "ann@x.org")));
        assert_eq!(ids.len(), 1);
        assert_eq!(tokenize("@author", &s, &none(), &BTreeSet::new()).0, "@author", "no argument, nothing hashed");
        assert_eq!(tokenize("@author <ann@x.org>", &s, &none(), &BTreeSet::new()).0, format!("@author [person:{}]", person_id(&s, "", "ann@x.org")), "a tag is not a name");
    }
}

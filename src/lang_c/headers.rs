//! # Which `.h` files are C++
//!
//! A `.h` file is C or C++ by who includes it, not by its name. A header that
//! a C source reaches (a `.c` file, or a Go file's cgo preamble), directly or
//! through other headers, is C and is read as C. A header that only C++, CUDA
//! or HIP sources reach is C++: reading it as C would only give error nodes,
//! so it is not read, and the build counts it as not read. A header nothing
//! includes is C in a tree with C sources, and C++ in a tree with C++
//! sources and none in C.
//!
//! An include names a header of the tree when one ends in its path. The quoted
//! form (`#include "x/y.h"`) is the file next to the includer first; both forms
//! are then every header whose path ends in it, as the C reader looks a header up
//! in every header directory (a tree that includes its own headers as
//! `<lib/x.h>` finds them through `-I`). A name no header of the tree ends in,
//! such as `<stdio.h>`, is the system's.

use std::collections::{BTreeMap, BTreeSet};

/// What a file is, for deciding its headers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Includer {
    /// `.c`, or a Go file with `import "C"`.
    C,
    /// `.cpp`, `.cc`, `.cxx`, `.hpp`, `.hh`, `.hxx`, `.cu`, `.cuh`, `.hip`, `.mm`.
    Cpp,
    /// A `.h` file: what it is follows from who reaches it.
    Header,
}

/// The extensions of C++, CUDA and HIP sources and headers.
pub const CPP_EXTENSIONS: &[&str] = &["cpp", "cc", "cxx", "c++", "hpp", "hh", "hxx", "h++", "ipp", "tpp", "cu", "cuh", "hip", "mm"];

/// One `#include`: the name written, and whether it was written `<…>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Include {
    pub name: String,
    pub angle: bool,
}

/// The includes a source writes, in both forms. In a Go file the cgo preamble's
/// lines count too, written as comments (`// #include "x.h"`).
pub fn includes(text: &str, go: bool) -> Vec<Include> {
    let mut out = Vec::new();
    for line in text.lines() {
        let mut l = line.trim_start();
        if go {
            if let Some(rest) = l.strip_prefix("//") {
                l = rest.trim_start();
            }
        }
        let Some(rest) = l.strip_prefix('#') else { continue };
        let Some(rest) = rest.trim_start().strip_prefix("include") else { continue };
        let rest = rest.trim_start();
        let (angle, close, rest) = if let Some(r) = rest.strip_prefix('"') {
            (false, '"', r)
        } else if let Some(r) = rest.strip_prefix('<') {
            (true, '>', r)
        } else {
            continue;
        };
        if let Some(end) = rest.find(close) {
            out.push(Include { name: rest[..end].to_string(), angle });
        }
    }
    out
}

fn dir_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(d, _)| d)
}

/// `a/./b/../c` → `a/c`.
fn normalize(path: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            s => out.push(s),
        }
    }
    out.join("/")
}

/// The `.h` files (repository-relative paths) that are C++, from every
/// source's kind and quoted includes (`files`) and the tree's `.h` files.
pub fn cpp_headers(files: &[(String, Includer, Vec<Include>)], headers: &BTreeSet<String>) -> BTreeSet<String> {
    // A header by every tail of its path that follows a `/`, for includes
    // that name a header from another directory.
    let mut by_tail: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for h in headers {
        by_tail.entry(h.as_str()).or_default().push(h);
        for (i, _) in h.match_indices('/') {
            by_tail.entry(&h[i + 1..]).or_default().push(h);
        }
    }
    let resolve = |from: &str, inc: &Include| -> Vec<String> {
        if !inc.angle {
            let near = normalize(&format!("{}/{}", dir_of(from), inc.name));
            if headers.contains(&near) {
                return vec![near];
            }
        }
        by_tail.get(normalize(&inc.name).as_str()).map(|v| v.iter().map(|s| s.to_string()).collect()).unwrap_or_default()
    };
    let includes: BTreeMap<&str, &Vec<Include>> = files.iter().map(|(p, _, inc)| (p.as_str(), inc)).collect();
    let reached_from = |kind: Includer| -> BTreeSet<String> {
        let mut seen: BTreeSet<String> = BTreeSet::new();
        let mut todo: Vec<String> = Vec::new();
        for (p, k, inc) in files {
            if *k == kind {
                todo.extend(inc.iter().flat_map(|i| resolve(p, i)));
            }
        }
        while let Some(h) = todo.pop() {
            if seen.insert(h.clone()) {
                if let Some(inc) = includes.get(h.as_str()) {
                    todo.extend(inc.iter().flat_map(|i| resolve(&h, i)));
                }
            }
        }
        seen
    };
    let c = reached_from(Includer::C);
    let cpp = reached_from(Includer::Cpp);
    let has_c = files.iter().any(|(_, k, _)| *k == Includer::C);
    let has_cpp = files.iter().any(|(_, k, _)| *k == Includer::Cpp);
    headers
        .iter()
        .filter(|h| !c.contains(*h) && (cpp.contains(*h) || (has_cpp && !has_c)))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(path: &str, k: Includer, inc: &[&str]) -> (String, Includer, Vec<Include>) {
        (path.to_string(), k, inc.iter().map(|s| Include { name: s.to_string(), angle: false }).collect())
    }

    fn set(v: &[&str]) -> BTreeSet<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn includes_are_read_in_both_forms_and_cgo_ones_only_in_go() {
        let src = "#include \"a.h\"\n  #  include \"sub/b.h\"\n#include <lib/d.h>\n// #include \"c.h\"\n";
        let q = |n: &str| Include { name: n.to_string(), angle: false };
        let a = |n: &str| Include { name: n.to_string(), angle: true };
        assert_eq!(includes(src, false), vec![q("a.h"), q("sub/b.h"), a("lib/d.h")]);
        assert_eq!(includes(src, true), vec![q("a.h"), q("sub/b.h"), a("lib/d.h"), q("c.h")]);
    }

    /// A tree that includes its own headers with `<…>` (found through `-I`):
    /// they count as includes, looked up by the tail of their path only, never
    /// preferring the includer's own directory as `"…"` does.
    #[test]
    fn an_angle_include_of_a_header_in_the_tree_counts() {
        let headers = set(&["src/lib/w.h", "src/lib/v.h", "src/z/w.h"]);
        let a = |n: &str| Include { name: n.to_string(), angle: true };
        let files = vec![
            ("src/z/z.cpp".to_string(), Includer::Cpp, vec![a("w.h")]),
            ("src/c/x.c".to_string(), Includer::C, vec![a("lib/v.h"), a("stdio.h")]),
            ("src/lib/w.h".to_string(), Includer::Header, vec![]),
            ("src/lib/v.h".to_string(), Includer::Header, vec![]),
            ("src/z/w.h".to_string(), Includer::Header, vec![]),
        ];
        assert_eq!(cpp_headers(&files, &headers), set(&["src/lib/w.h", "src/z/w.h"]));
    }

    #[test]
    fn a_header_is_cpp_only_when_no_c_source_reaches_it() {
        let headers = set(&["src/a.h", "src/b.h", "src/c.h", "src/d.h", "src/e.h", "src/lone.h", "inc/sub/s.h"]);
        let files = vec![
            f("src/x.c", Includer::C, &["a.h"]),
            f("src/y.cpp", Includer::Cpp, &["b.h", "d.h", "sub/s.h"]),
            f("src/b.h", Includer::Header, &["c.h"]),
            f("src/a.h", Includer::Header, &["d.h"]),
            f("main.go", Includer::C, &["src/e.h"]),
            f("src/a.h", Includer::Header, &["d.h"]),
            f("src/c.h", Includer::Header, &[]),
            f("src/d.h", Includer::Header, &[]),
            f("src/e.h", Includer::Header, &[]),
            f("src/lone.h", Includer::Header, &[]),
            f("inc/sub/s.h", Includer::Header, &[]),
        ];
        // b.h only C++ reaches; c.h through b.h; s.h by its path's tail.
        // a.h (x.c), d.h (a.h, though y.cpp too), e.h (cgo), lone.h (the tree has C) stay C.
        assert_eq!(cpp_headers(&files, &headers), set(&["inc/sub/s.h", "src/b.h", "src/c.h"]));
    }

    #[test]
    fn in_a_tree_without_c_sources_a_header_nothing_includes_is_cpp() {
        let headers = set(&["lib/used.h", "lib/lone.h"]);
        let files = vec![f("lib/k.cu", Includer::Cpp, &["used.h"]), f("lib/used.h", Includer::Header, &[]), f("lib/lone.h", Includer::Header, &[])];
        assert_eq!(cpp_headers(&files, &headers), set(&["lib/lone.h", "lib/used.h"]));
        // A tree of C alone keeps every header.
        let files = vec![f("lib/k.c", Includer::C, &["used.h"]), f("lib/used.h", Includer::Header, &[]), f("lib/lone.h", Includer::Header, &[])];
        assert!(cpp_headers(&files, &headers).is_empty());
    }
}

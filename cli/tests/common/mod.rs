//! Fixtures shared by the integration tests: repositories built with
//! `ontosys init` in a temporary folder.
#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const RUST: &str = r#"//! Crate doc.
use std::fmt::{self, Display};
pub mod inner {
    pub fn f() {}
}
/// A point.
#[derive(Debug, Clone)]
pub struct Point<'a, T: Display, const N: usize> {
    pub x: T,
    name: &'a str,
}
pub struct Unit;
pub struct Pair(pub u8, u8);
pub enum Shape {
    Circle { r: f64 },
    Square(f64),
    Empty = 3,
}
pub unsafe trait Raw: Send {
    type Out;
    const K: u8;
    fn get(&self) -> Self::Out;
}
pub trait Named {
    fn name(&self) -> String {
        String::new()
    }
}
impl<'a, T: Display, const N: usize> Point<'a, T, N> {
    pub async fn len(&mut self, other: &Point<'a, T, N>) -> usize {
        N
    }
}
unsafe impl Raw for Unit {
    type Out = u8;
    const K: u8 = 1;
    fn get(&self) -> u8 {
        1
    }
}
impl !Sync for Unit {}
pub const LIMIT: u32 = 10;
pub static mut COUNT: u32 = 0;
pub type Id = u64;
macro_rules! twice {
    ($x:expr) => {
        $x * 2
    };
}
extern "C" {
    fn abs(x: i32) -> i32;
}
pub const unsafe fn raw() -> u8 {
    1
}
pub fn call(xs: &[u32]) -> u32 {
    inner::f();
    let mut n = 0;
    for x in xs {
        n += twice!(*x);
    }
    n
}
"#;

pub const PYTHON: &str = r#""""Module doc."""
import os
from typing import List as L

LIMIT = 10
counter: int = 0


class Base:
    pass


class Box(Base):
    """A box."""

    size: int = 1

    def __init__(self, n: int = 2):
        self.n = n

    @property
    def area(self) -> int:
        return self.n * self.n

    async def fetch(self, *args, **kw):
        for x in args:
            await x


def helper(xs: L[int]) -> int:
    return sum(xs)
"#;

pub const GO: &str = r#"// Package m does things.
package m

import "fmt"

// Reader reads.
type Reader interface {
	Read(p []byte) (int, error)
}

type Base struct{ ID int }

// File is a file.
type File struct {
	Base
	Name string `json:"name"`
}

const Max = 3

var Count = 0

type Alias = int

func (f *File) Read(p []byte) (int, error) {
	for i := range p {
		fmt.Println(f.Name, i)
	}
	return len(p), nil
}

func New() *File { return &File{} }
"#;

pub const TS: &str = r#"import { readFile } from "fs";
export interface Shape {
  area(): number;
  name?: string;
}
export enum Color {
  Red,
  Green = 2,
}
export type Id = string;
export class Square implements Shape {
  private side: number = 1;
  constructor(side: number) {
    this.side = side;
  }
  area(): number {
    return this.side * this.side;
  }
  static make(): Square {
    return new Square(1);
  }
}
export async function load(path: string): Promise<string> {
  return path;
}
export const LIMIT = 10;
"#;

pub const JS: &str = r#"const fs = require("fs");
export function add(a, b = 1) {
  return a + b;
}
export class Counter {
  constructor() {
    this.n = 0;
  }
  inc() {
    for (let i = 0; i < this.n; i++) {}
    this.n++;
  }
}
export const twice = (x) => x * 2;
"#;

pub const C_HEADER: &str = "#ifndef UTIL_H\n#define UTIL_H\n#include <stdio.h>\n#define MAX(a, b) ((a) > (b) ? (a) : (b))\n\
    typedef int (*op)(int);\n/* A point. */\nstruct point { int x; int y; };\nunion cell { int i; float f; };\n\
    enum color { RED, GREEN = 2 };\nint helper(int x);\nstatic inline int twice(int x) { return x * 2; }\n#endif\n";

pub const C_SOURCE: &str = "#include \"util.h\"\nstatic int counter = 0;\nint helper(int x) { return MAX(x, counter); }\n\
    int apply(op fn, int x) { return fn(x); }\nint spin(int n) { int i = 0; again: if (i < n) { i++; goto again; } return i; }\n\
    int main(void) { struct point p = { 1, 2 }; printf(\"%d\\n\", helper(p.x) + twice(p.y)); return 0; }\n";

pub fn build(name: &str, files: &[(&str, &str)]) -> PathBuf {
    built(name, files, None)
}

/// `build`, with a gitlink to `commit` at `path` staged before the commit.
pub fn build_with_gitlink(name: &str, files: &[(&str, &str)], path: &str, commit: &str) -> PathBuf {
    built(name, files, Some((path, commit)))
}

fn built(name: &str, files: &[(&str, &str)], gitlink: Option<(&str, &str)>) -> PathBuf {
    let repo = std::env::temp_dir().join(format!("ontosys-vocab-{name}-{}", std::process::id())).join(name);
    let _ = fs::remove_dir_all(&repo);
    for (path, text) in files {
        let p = repo.join(path);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }
    let git = |args: &[&str]| assert!(Command::new("git").args(args).current_dir(&repo).output().unwrap().status.success(), "git {args:?}");
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    if let Some((path, commit)) = gitlink {
        git(&["update-index", "--add", "--cacheinfo", &format!("160000,{commit},{path}")]);
    }
    git(&["-c", "user.name=t", "-c", "user.email=t@localhost", "commit", "-qm", "c"]);
    let out = Command::new(env!("CARGO_BIN_EXE_ontosys")).arg("init").current_dir(&repo).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    repo.join(".ontosys/data")
}

/// Runs `ontosys` with `args` in the repository of the data folder `data`,
/// asserts it succeeded, and gives what it printed.
pub fn ontosys(data: &Path, args: &[&str]) -> String {
    let repo = data.parent().unwrap().parent().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_ontosys")).args(args).current_dir(repo).output().unwrap();
    assert!(out.status.success(), "ontosys {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// `build`, then a build that reads the narratives too.
pub fn narrated(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let data = build(name, files);
    ontosys(&data, &["build", "--narratives"]);
    data
}

pub fn read(data: &Path, file: &str) -> String {
    fs::read_to_string(data.join(file)).unwrap_or_default()
}

/// Every language, with most of what each declares.
pub const EVERY_LANGUAGE: &[(&str, &str)] = &[
    ("README.md", "# All\n\nEvery language.\n"),
    ("Cargo.toml", "[package]\nname = \"all\"\nversion = \"0.1.0\"\n"),
    ("src/lib.rs", RUST),
    ("pkg/mod.py", PYTHON),
    ("go.mod", "module example.com/m\n\ngo 1.21\n"),
    ("m.go", GO),
    ("m_test.go", "package m\n\nimport \"testing\"\n\nfunc TestNew(t *testing.T) { New() }\n"),
    ("web/app.ts", TS),
    ("web/util.js", JS),
    ("csrc/util.h", C_HEADER),
    ("csrc/util.c", C_SOURCE),
];

/// A repository of [`EVERY_LANGUAGE`], built.
pub fn every_language(name: &str) -> PathBuf {
    build(name, EVERY_LANGUAGE)
}

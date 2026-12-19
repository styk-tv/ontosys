# Record-type fixtures

The same record type in five languages: `Spec`, with five members (a required
string, an optional number, a list of strings, a named type `Mode`, and
`Address`), and `Address` in a second file, reached through an import alias
where the language has one. Go adds a member of a type from another module
(`*common.Thing`).

`tests/members.rs` builds each directory as a repository and checks how the
graph presents the members, the type docs, the declared types and the links.

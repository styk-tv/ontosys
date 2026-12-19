//! # Markdown Parser
//!
//! Extracts headings and content from Markdown files for the docs metadata layer.

use serde::Serialize;

/// A heading extracted from a Markdown file
#[derive(Debug, Clone, Serialize)]
pub struct MarkdownHeading {
    pub level: usize,
    pub text: String,
    pub line: usize,
}

/// Parsed content of a Markdown file
#[derive(Debug, Clone, Serialize)]
pub struct MarkdownFile {
    pub headings: Vec<MarkdownHeading>,
    pub content: String,
}

/// Parse a Markdown file, extracting headings and preserving full content.
///
/// Detects ATX-style headings (`# `, `## `, etc.) at the start of lines. No
/// line of a fenced code block, its fence lines included, is a heading.
pub fn parse_markdown(source: &str) -> MarkdownFile {
    let mut headings = Vec::new();
    // The open fence's character and length
    let mut fence: Option<(u8, usize)> = None;

    for (line_num, line) in source.lines().enumerate() {
        if let Some((ch, len)) = fence {
            if closes_fence(line, ch, len) {
                fence = None;
            }
            continue;
        }
        if let Some(open) = opening_fence(line) {
            fence = Some(open);
            continue;
        }
        let trimmed = line.trim();

        // ATX-style headings: count leading '#' characters
        if trimmed.starts_with('#') {
            let level = trimmed.chars().take_while(|&c| c == '#').count();
            if level <= 6 {
                let text = trimmed[level..].trim().to_string();
                // Only count as heading if there's a space after the '#' chars (or text is empty)
                if text.is_empty() || trimmed.as_bytes().get(level) == Some(&b' ') {
                    // Remove optional trailing '#' characters
                    let text = text.trim_end_matches('#').trim().to_string();
                    headings.push(MarkdownHeading {
                        level,
                        text,
                        line: line_num + 1,
                    });
                }
            }
        }
    }

    MarkdownFile {
        headings,
        content: source.to_string(),
    }
}

/// A line's fence run, after an indent of 0 to 3 spaces: its character and
/// length, and the rest of the line.
fn fence_run(line: &str) -> Option<(u8, usize, &str)> {
    let rest = line.trim_start_matches(' ');
    if line.len() - rest.len() > 3 {
        return None;
    }
    let ch = *rest.as_bytes().first().filter(|c| matches!(c, b'`' | b'~'))?;
    let len = rest.bytes().take_while(|&c| c == ch).count();
    Some((ch, len, &rest[len..]))
}

/// CommonMark's opening code fence: 3 or more backticks or tildes; a backtick
/// fence's info string holds no backtick.
fn opening_fence(line: &str) -> Option<(u8, usize)> {
    let (ch, len, info) = fence_run(line)?;
    (len >= 3 && !(ch == b'`' && info.contains('`'))).then_some((ch, len))
}

/// A closing fence for one of `ch` and `len`: the same character, at least as
/// many, nothing but whitespace after.
fn closes_fence(line: &str, ch: u8, len: usize) -> bool {
    fence_run(line).is_some_and(|(c, n, rest)| c == ch && n >= len && rest.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_headings() {
        let source = "# Title\n\nSome text\n\n## Section\n\n### Subsection\n";
        let result = parse_markdown(source);

        assert_eq!(result.headings.len(), 3);

        assert_eq!(result.headings[0].level, 1);
        assert_eq!(result.headings[0].text, "Title");
        assert_eq!(result.headings[0].line, 1);

        assert_eq!(result.headings[1].level, 2);
        assert_eq!(result.headings[1].text, "Section");
        assert_eq!(result.headings[1].line, 5);

        assert_eq!(result.headings[2].level, 3);
        assert_eq!(result.headings[2].text, "Subsection");
        assert_eq!(result.headings[2].line, 7);
    }

    #[test]
    fn preserves_content() {
        let source = "# Hello\n\nWorld";
        let result = parse_markdown(source);
        assert_eq!(result.content, source);
    }

    #[test]
    fn heading_with_trailing_hashes() {
        let source = "## Section ##\n";
        let result = parse_markdown(source);
        assert_eq!(result.headings[0].text, "Section");
    }

    #[test]
    fn no_headings() {
        let source = "Just text\nMore text\n";
        let result = parse_markdown(source);
        assert!(result.headings.is_empty());
    }

    fn heading_texts(source: &str) -> Vec<String> {
        parse_markdown(source).headings.into_iter().map(|h| h.text).collect()
    }

    #[test]
    fn a_hash_inside_a_fence_is_not_a_heading() {
        assert_eq!(heading_texts("## Real\n\n```bash\n# not a heading\n```\n"), vec!["Real"]);
    }

    #[test]
    fn tilde_fences_and_longer_closers() {
        assert_eq!(heading_texts("~~~~\n# no\n~~~\n# still no\n~~~~\n# Yes\n"), vec!["Yes"]);
    }

    #[test]
    fn an_unclosed_fence_runs_to_the_end() {
        assert_eq!(heading_texts("# A\n```\n# no\n"), vec!["A"]);
    }

    #[test]
    fn a_fence_indented_four_spaces_is_not_a_fence() {
        assert_eq!(heading_texts("    ```\n# Yes\n"), vec!["Yes"]);
    }

    #[test]
    fn a_backtick_in_a_backtick_info_string_makes_no_fence() {
        assert_eq!(heading_texts("```a`b\n# Yes\n"), vec!["Yes"]);
    }

    #[test]
    fn a_closer_with_text_after_it_does_not_close() {
        assert_eq!(heading_texts("```\n# no\n``` x\n# still no\n```\n# Yes\n"), vec!["Yes"]);
    }

    #[test]
    fn a_closer_of_the_other_character_does_not_close() {
        assert_eq!(heading_texts("```\n# no\n~~~\n# still no\n```\n# Yes\n"), vec!["Yes"]);
    }

    #[test]
    fn a_fence_indented_three_spaces_is_a_fence() {
        assert_eq!(heading_texts("   ```\n# no\n```\n# Yes\n"), vec!["Yes"]);
    }

    #[test]
    fn heading_without_space_is_not_heading() {
        let source = "#hashtag is not a heading\n";
        let result = parse_markdown(source);
        assert!(result.headings.is_empty());
    }

    #[test]
    fn seven_hashes_are_not_a_heading() {
        assert_eq!(heading_texts("####### Seven\n###### Six\n"), vec!["Six"]);
    }
}

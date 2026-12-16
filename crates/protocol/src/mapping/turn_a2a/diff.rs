//! A unified diff of two texts, for `Activity{diff}` artifacts.
//!
//! One hunk from the first changed line to the last, with up to 3 lines of context either
//! side; inside it, lines common to both sides stay context (an LCS), unless the changed
//! middle is too large to compare cheaply, where it is all removed then all added. The result
//! is always a valid diff of `old` → `new`, just not always the smallest.

/// Lines of context around the hunk.
const CONTEXT: usize = 3;
/// The largest changed middle (old lines × new lines) compared line by line.
const MAX_CELLS: usize = 1 << 20;

/// `--- a/<path>` / `+++ b/<path>` (`/dev/null` for a new file, `old: None`) and one hunk.
/// Two equal texts give the two header lines only.
pub fn unified_diff(path: &str, old: Option<&str>, new: &str) -> String {
    let a: Vec<&str> = old
        .map(|text| text.split_inclusive('\n').collect())
        .unwrap_or_default();
    let b: Vec<&str> = new.split_inclusive('\n').collect();
    let mut out = String::new();
    out.push_str(&match old {
        Some(_) => format!("--- a/{path}\n"),
        None => "--- /dev/null\n".to_owned(),
    });
    out.push_str(&format!("+++ b/{path}\n"));
    if a == b {
        return out;
    }

    let prefix = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let suffix = a[prefix..]
        .iter()
        .rev()
        .zip(b[prefix..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (mid_a, mid_b) = (&a[prefix..a.len() - suffix], &b[prefix..b.len() - suffix]);

    let start = prefix.saturating_sub(CONTEXT);
    let after = suffix.min(CONTEXT);
    let old_len = a.len() - suffix + after - start;
    let new_len = b.len() - suffix + after - start;
    out.push_str(&format!(
        "@@ -{} +{} @@\n",
        range(start, old_len),
        range(start, new_len)
    ));
    for line in &a[start..prefix] {
        push(&mut out, ' ', line);
    }
    for (sign, line) in middle(mid_a, mid_b) {
        push(&mut out, sign, line);
    }
    for line in &a[a.len() - suffix..a.len() - suffix + after] {
        push(&mut out, ' ', line);
    }
    out
}

/// `start,len` in unified-diff form (1-based; an empty range names the line before it).
fn range(start: usize, len: usize) -> String {
    let first = if len == 0 { start } else { start + 1 };
    if len == 1 {
        first.to_string()
    } else {
        format!("{first},{len}")
    }
}

fn push(out: &mut String, sign: char, line: &str) {
    out.push(sign);
    out.push_str(line);
    if !line.ends_with('\n') {
        out.push_str("\n\\ No newline at end of file\n");
    }
}

/// The changed middle as signed lines: `' '` kept, `'-'` removed, `'+'` added.
fn middle<'t>(a: &[&'t str], b: &[&'t str]) -> Vec<(char, &'t str)> {
    let (n, m) = (a.len(), b.len());
    if n == 0 || m == 0 || n.saturating_mul(m) > MAX_CELLS {
        let mut ops: Vec<(char, &str)> = a.iter().map(|line| ('-', *line)).collect();
        ops.extend(b.iter().map(|line| ('+', *line)));
        return ops;
    }
    // lcs[i][j]: LCS length of a[i..] and b[j..].
    let width = m + 1;
    let mut lcs = vec![0u32; (n + 1) * width];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[i * width + j] = if a[i] == b[j] {
                lcs[(i + 1) * width + j + 1] + 1
            } else {
                lcs[(i + 1) * width + j].max(lcs[i * width + j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut ops = Vec::with_capacity(n + m);
    while i < n && j < m {
        if a[i] == b[j] {
            ops.push((' ', a[i]));
            i += 1;
            j += 1;
        } else if lcs[(i + 1) * width + j] >= lcs[i * width + j + 1] {
            ops.push(('-', a[i]));
            i += 1;
        } else {
            ops.push(('+', b[j]));
            j += 1;
        }
    }
    ops.extend(a[i..].iter().map(|line| ('-', *line)));
    ops.extend(b[j..].iter().map(|line| ('+', *line)));
    ops
}

#[cfg(test)]
mod tests {
    use super::unified_diff;

    /// Applies a diff made by [`unified_diff`] to `old`.
    fn apply(old: &str, diff: &str) -> String {
        let old: Vec<&str> = old.split_inclusive('\n').collect();
        let mut lines = diff.split_inclusive('\n').skip(2).peekable();
        let Some(header) = lines.next() else {
            return old.concat();
        };
        let start: usize = header
            .trim_start_matches("@@ -")
            .split([',', ' '])
            .next()
            .and_then(|n| n.parse().ok())
            .unwrap_or(0);
        let start = start.saturating_sub(1);
        let mut out: Vec<String> = old[..start].iter().map(|s| (*s).to_owned()).collect();
        let mut at = start;
        while let Some(line) = lines.next() {
            let no_newline = lines.peek() == Some(&"\\ No newline at end of file\n");
            let mut body = line[1..].to_owned();
            if no_newline {
                body.pop();
                lines.next();
            }
            match &line[..1] {
                " " => {
                    out.push(body);
                    at += 1;
                }
                "-" => at += 1,
                "+" => out.push(body),
                other => panic!("bad line {other:?}"),
            }
        }
        out.extend(old[at..].iter().map(|s| (*s).to_owned()));
        out.concat()
    }

    #[test]
    fn new_file() {
        let diff = unified_diff("a.txt", None, "one\ntwo\n");
        assert_eq!(
            diff,
            "--- /dev/null\n+++ b/a.txt\n@@ -0,0 +1,2 @@\n+one\n+two\n"
        );
    }

    #[test]
    fn change_in_the_middle_keeps_context() {
        let old = "1\n2\n3\n4\n5\n6\n7\n8\n9\n";
        let new = "1\n2\n3\n4\nfive\n6\n7\n8\n9\n";
        let diff = unified_diff("n", Some(old), new);
        assert_eq!(
            diff,
            "--- a/n\n+++ b/n\n@@ -2,7 +2,7 @@\n 2\n 3\n 4\n-5\n+five\n 6\n 7\n 8\n"
        );
        assert_eq!(apply(old, &diff), new);
    }

    #[test]
    fn equal_texts_have_no_hunk() {
        assert_eq!(unified_diff("x", Some("a\n"), "a\n"), "--- a/x\n+++ b/x\n");
    }

    #[test]
    fn missing_final_newline_and_round_trips() {
        let cases = [
            ("a\nb\nc", "a\nB\nc"),
            ("", "x"),
            ("x\n", ""),
            ("a\nb\nc\nd\ne\nf\ng\n", "b\nc\nX\nd\nf\ng\nh\n"),
            ("same\nline\n", "same\nline\nmore"),
        ];
        for (old, new) in cases {
            let diff = unified_diff("f", Some(old), new);
            assert_eq!(apply(old, &diff), new, "{old:?} -> {new:?}\n{diff}");
        }
    }
}

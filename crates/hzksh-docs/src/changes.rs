//! The "What changed" page: for each release, the titles of the pull
//! requests merged since the one before, grouped by their type, read from
//! the merge commits of the local git history (no network). Pull requests
//! merged after the last tag come first, as not released yet.

use std::process::Command;

/// `(number, title)` of the pull request a merge commit brought in.
/// `Merge #12: feat: x [skip ci]` (merged here), or `Merge pull request #12
/// from owner/branch` with the title in the body (merged on GitHub).
pub fn pull_request(subject: &str, body: &str) -> Option<(u32, String)> {
    if let Some(rest) = subject.strip_prefix("Merge pull request #") {
        let number = rest.split_whitespace().next()?.parse().ok()?;
        let title = body.lines().map(str::trim).find(|line| !line.is_empty())?;
        return Some((number, title.to_owned()));
    }
    let rest = subject.strip_prefix("Merge #")?;
    let (number, title) = rest.split_once(": ")?;
    let title = title.trim().trim_end_matches("[skip ci]").trim_end();
    Some((number.parse().ok()?, title.to_owned()))
}

/// The groups of a release, in order: `(heading, types)`.
const GROUPS: &[(&str, &[&str])] = &[
    ("New", &["feat"]),
    ("Fixed", &["fix"]),
    ("Faster", &["perf"]),
    ("Documentation", &["docs"]),
];

/// `feat(x): title` → (`feat`, `title`); a title without a type is `other`.
fn split_type(title: &str) -> (&str, &str) {
    let Some((head, rest)) = title.split_once(": ") else {
        return ("other", title);
    };
    let kind = head.split('(').next().unwrap_or(head);
    match kind.chars().all(|c| c.is_ascii_lowercase()) && !kind.is_empty() {
        true => (kind, rest),
        false => ("other", title),
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// One release's part of the page. `chore: release X` pull requests only
/// bump the version and are left out.
pub fn release_html(heading: &str, pulls: &[(u32, String)], repo: &str) -> String {
    let pulls: Vec<&(u32, String)> = pulls
        .iter()
        .filter(|(_, title)| !title.starts_with("chore: release"))
        .collect();
    let mut out = format!("<h2>{}</h2>\n", escape(heading));
    if pulls.is_empty() {
        out.push_str("<p>Only the version changed.</p>\n");
        return out;
    }
    let mut groups: Vec<(&str, Vec<String>)> = GROUPS
        .iter()
        .map(|(heading, _)| (*heading, Vec::new()))
        .collect();
    let mut other = Vec::new();
    for (number, title) in pulls {
        let (kind, text) = split_type(title);
        let item = format!(
            "<li>{} (<a href=\"{repo}/pull/{number}\">#{number}</a>)</li>",
            escape(text)
        );
        match GROUPS.iter().position(|(_, kinds)| kinds.contains(&kind)) {
            Some(index) => groups[index].1.push(item),
            None => other.push(item),
        }
    }
    groups.push(("Other", other));
    for (heading, items) in groups.iter().filter(|(_, items)| !items.is_empty()) {
        out.push_str(&format!(
            "<h3>{heading}</h3>\n<ul>\n{}\n</ul>\n",
            items.join("\n")
        ));
    }
    out
}

fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The pull requests merged in `range` (`v0.9.0..v0.9.1`), newest first.
fn merged(range: &str) -> Vec<(u32, String)> {
    let log = git(&["log", "--merges", "--format=%s%x1f%b%x1e", range]).unwrap_or_default();
    log.split('\u{1e}')
        .filter_map(|entry| {
            let (subject, body) = entry.trim_start_matches('\n').split_once('\u{1f}')?;
            pull_request(subject, body)
        })
        .collect()
}

/// The whole page body; without git (a source tarball) a note says so.
pub fn page(repo: &str) -> String {
    let Some(tags) = git(&["tag", "--list", "v*", "--sort=-v:refname"]) else {
        return "<p>This copy was built without its git history, which this page is made from.</p>"
            .to_owned();
    };
    let tags: Vec<&str> = tags.lines().filter(|tag| !tag.is_empty()).collect();
    let mut out = String::new();
    if let Some(latest) = tags.first() {
        let unreleased = merged(&format!("{latest}..HEAD"));
        if !unreleased.is_empty() {
            out.push_str(&release_html("Not released yet", &unreleased, repo));
        }
    }
    for (index, tag) in tags.iter().enumerate() {
        let range = match tags.get(index + 1) {
            Some(previous) => format!("{previous}..{tag}"),
            None => (*tag).to_owned(),
        };
        let date = git(&["log", "-1", "--format=%cs", tag]).unwrap_or_default();
        let heading = format!("{} · {}", tag.trim_start_matches('v'), date.trim());
        out.push_str(&release_html(&heading, &merged(&range), repo));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_kinds_of_merge_give_the_pull_request() {
        assert_eq!(
            pull_request("Merge #210: feat: a tip a day [skip ci]", ""),
            Some((210, "feat: a tip a day".to_owned()))
        );
        assert_eq!(
            pull_request(
                "Merge pull request #34 from LouisRiverstone/release/0.2.0",
                "\nchore: release 0.2.0\n"
            ),
            Some((34, "chore: release 0.2.0".to_owned()))
        );
        assert_eq!(pull_request("Merge branch 'main'", ""), None);
        assert_eq!(pull_request("Merge #x: y", ""), None);
    }

    #[test]
    fn a_release_groups_its_pull_requests_by_type() {
        let pulls = vec![
            (3, "fix(prompt): the <dir> segment".to_owned()),
            (2, "feat: serve".to_owned()),
            (4, "chore: release 1.0.0".to_owned()),
            (1, "Tidy up".to_owned()),
        ];
        let html = release_html("1.0.0 · 2027-01-01", &pulls, "https://x");
        assert!(html.starts_with("<h2>1.0.0 · 2027-01-01</h2>"));
        let new = html.find("<h3>New</h3>").unwrap();
        let fixed = html.find("<h3>Fixed</h3>").unwrap();
        let other = html.find("<h3>Other</h3>").unwrap();
        assert!(new < fixed && fixed < other);
        assert!(
            html.contains("<li>the &lt;dir&gt; segment (<a href=\"https://x/pull/3\">#3</a>)</li>")
        );
        assert!(html.contains("<li>Tidy up (<a href=\"https://x/pull/1\">#1</a>)</li>"));
        assert!(!html.contains("release 1.0.0"));
        assert!(
            release_html("0.1.1", &[(9, "chore: release 0.1.1".to_owned())], "x")
                .contains("Only the version changed")
        );
    }

    #[test]
    fn the_page_has_every_tag_of_this_repository() {
        let html = page("https://x");
        assert!(
            html.contains("<h2>0.9.1 · "),
            "{}",
            &html[..html.len().min(300)]
        );
        assert!(html.contains("<h2>0.2.0 · "));
    }
}

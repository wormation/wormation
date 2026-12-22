use regex::Regex;
use semver::Version;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

#[derive(Debug, PartialEq)]
pub enum Availability {
    Available,
    Partial,
    Unavailable,
}

pub struct History {
    pub availability: Availability,
    pub releases: Vec<Release>,
}

pub struct Release {
    pub version: Version,
    pub release_date: Option<String>,
    pub yanked: bool,
    pub is_current: bool,
    pub summary: Option<String>,
    pub compare_url: Option<String>,
    pub sections: Vec<Section>,
}

pub struct Section {
    pub title: String,
    pub items: Vec<String>,
}

fn version(text: &str) -> Option<Version> {
    Version::parse(text.strip_prefix('v').unwrap_or(text)).ok()
}

fn heading(line: &str) -> Option<Release> {
    let mut parts = line.split_whitespace();
    let label = parts.next()?;
    let version = version(
        label
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(label),
    )?;
    let mut release_date = None;
    let mut yanked = false;
    while let Some(word) = parts.next() {
        match word {
            "[YANKED]" => yanked = true,
            "-" => {
                let date = parts.next()?;
                chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()?;
                release_date = Some(date.to_string());
            }
            _ => return None,
        }
    }
    Some(Release {
        version,
        release_date,
        yanked,
        is_current: false,
        summary: None,
        compare_url: None,
        sections: vec![],
    })
}

fn append(text: &mut String, line: &str) {
    if !text.is_empty() {
        text.push(' ');
    }
    text.push_str(line.trim());
}

pub fn parse(input: &str, installed: &str) -> History {
    let mut history = History {
        availability: Availability::Unavailable,
        releases: vec![],
    };
    let Some(installed) = version(installed) else {
        return history;
    };
    history.releases = parse_all(input)
        .into_iter()
        .filter_map(|mut r| {
            let order = r.version.cmp_precedence(&installed);
            r.is_current = order.is_eq();
            (!order.is_gt()).then_some(r)
        })
        .collect();
    if let Some(first) = history.releases.first() {
        history.availability = if first.is_current {
            Availability::Available
        } else {
            Availability::Partial
        };
    }
    history
}

pub fn parse_all(input: &str) -> Vec<Release> {
    let mut releases = vec![];
    let mut seen = HashSet::new();
    let mut links = HashMap::new();
    let mut active = None;
    for line in input.lines() {
        if let Some(title) = line.strip_prefix("## ") {
            // Every heading closes the previous release, even if malformed or excluded.
            active = if let Some(release) = heading(title)
                && seen.insert(release.version.clone())
            {
                releases.push(release);
                releases.last_mut()
            } else {
                None
            };
            continue;
        }
        if let Some((label, target)) = line.strip_prefix('[').and_then(|s| s.split_once("]:")) {
            let url = target.trim();
            if let Some(key) = version(label)
                && url.starts_with("https://")
                && !url.contains(char::is_whitespace)
                && reqwest::Url::parse(url).is_ok()
            {
                links.insert(key, url.to_owned());
            }
            continue;
        }
        let Some(release) = active.as_deref_mut() else {
            continue;
        };
        if let Some(title) = line.strip_prefix("### ") {
            release.sections.push(Section {
                title: title.trim().to_owned(),
                items: vec![],
            });
        } else if let Some(section) = release.sections.last_mut() {
            if let Some(item) = line
                .strip_prefix(['-', '*', '+'])
                .and_then(|s| s.strip_prefix(' '))
            {
                section.items.push(item.trim().to_owned());
            } else if line.starts_with(char::is_whitespace)
                && !line.trim().is_empty()
                && let Some(item) = section.items.last_mut()
            {
                append(item, line);
            }
        } else if !line.trim().is_empty() {
            append(release.summary.get_or_insert_default(), line);
        }
    }
    for release in &mut releases {
        release.compare_url = links.remove(&release.version);
    }
    releases.sort_by(|a, b| b.version.cmp_precedence(&a.version));
    releases
}

pub struct Updates {
    pub installed_version_yanked: bool,
    pub latest_version: Option<String>,
    pub latest_release_date: Option<String>,
    pub releases_behind: u32,
    pub security_releases_behind: u32,
    pub newer_releases: Vec<(Release, Vec<SecurityMatch>)>,
}

pub struct SecurityMatch {
    pub section_title: String,
    pub item_text: String,
    /// None means the entry was explicitly listed under Security.
    pub indicator: Option<String>,
}

fn classify(release: &Release) -> Vec<SecurityMatch> {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    let pattern = PATTERN.get_or_init(|| Regex::new(concat!(
        r"(?i)\b(?:CVE-\d{4}-\d{4,}|GHSA-[a-z0-9]{4}-[a-z0-9]{4}-[a-z0-9]{4}|CWE-\d+|",
        r"security (?:fix|patch|advisory|issue|hardening|vulnerability)|vulnerabilit(?:y|ies)|",
        r"xss|cross-site scripting|csrf|cross-site request forgery|ssrf|server-side request forgery|",
        r"(?:sql|command|code) injection|(?:path|directory) traversal|open redirect|privilege escalation|",
        r"(?:authentication|authorization|auth) bypass|sandbox escape|remote code execution|rce|",
        r"denial of service|timing attack|clickjacking|session (?:fixation|hijacking)|arbitrary file (?:read|write))\b"
    )).unwrap());
    let mut matches = vec![];
    let mut inspect = |title: &str, text: &str, security: bool| {
        if text.is_empty() {
            return;
        }
        let indicator = if security {
            None
        } else if let Some(found) = pattern.find(text) {
            Some(found.as_str().to_owned())
        } else {
            return;
        };
        matches.push(SecurityMatch {
            section_title: title.into(),
            item_text: text.into(),
            indicator,
        });
    };
    if let Some(summary) = &release.summary {
        inspect("", summary, false);
    }
    for section in &release.sections {
        let title = section.title.to_ascii_lowercase();
        let security =
            title == "security" || title.starts_with("security ") || title.starts_with("security:");
        for item in &section.items {
            inspect(&section.title, item, security);
        }
    }
    matches
}

#[derive(serde::Deserialize, serde::Serialize)]
pub struct Publication {
    pub tag_name: String,
    pub draft: bool,
    pub prerelease: bool,
    pub published_at: Option<chrono::DateTime<chrono::Utc>>,
}

impl Publication {
    fn version(&self) -> Option<Version> {
        self.published_at?;
        if self.draft {
            return None;
        }
        Version::parse(self.tag_name.strip_prefix('v')?).ok()
    }

    pub fn published(&self) -> bool {
        self.version().is_some()
    }
}

fn confirmed_comparison(url: &str, head: &Version, published: &HashSet<Version>) -> bool {
    let Some((base, target)) = url
        .strip_prefix("https://github.com/wormation/wormation/compare/v")
        .and_then(|path| path.split_once("...v"))
    else {
        return false;
    };
    target == head.to_string()
        && Version::parse(base)
            .is_ok_and(|v| v.cmp_precedence(head).is_lt() && published.contains(&v))
}

pub fn evaluate_updates<'a>(
    input: &str,
    installed: &str,
    inventory: impl IntoIterator<Item = &'a Publication>,
) -> Option<Updates> {
    let installed = version(installed)?;
    let mut notes: HashMap<_, _> = parse_all(input)
        .into_iter()
        .map(|r| (r.version.clone(), r))
        .collect();
    let installed_version_yanked = notes.get(&installed).is_some_and(|r| r.yanked);
    let mut published = HashSet::new();
    let mut releases = vec![];
    for record in inventory {
        let Some(v) = record.version() else { continue };
        if !published.insert(v.clone())
            || (installed.pre.is_empty() && (record.prerelease || !v.pre.is_empty()))
        {
            continue;
        }
        let mut release = notes.remove(&v).unwrap_or_else(|| Release {
            version: v,
            release_date: None,
            yanked: false,
            is_current: false,
            summary: Some(
                "Release notes unavailable. Check again later for security information.".into(),
            ),
            compare_url: None,
            sections: vec![],
        });
        if !release.yanked {
            release.release_date = record.published_at.map(|t| t.date_naive().to_string());
            releases.push(release);
        }
    }
    if published.is_empty() {
        return None;
    }
    releases.sort_by(|a, b| b.version.cmp_precedence(&a.version));
    let latest_version = releases.first().map(|r| r.version.to_string());
    let latest_release_date = releases.first().and_then(|r| r.release_date.clone());
    let mut newer_releases: Vec<_> = releases
        .into_iter()
        .filter(|r| r.version.cmp_precedence(&installed).is_gt())
        .map(|mut r| {
            r.compare_url = r
                .compare_url
                .filter(|url| confirmed_comparison(url, &r.version, &published));
            let matches = classify(&r);
            (r, matches)
        })
        .collect();
    let releases_behind = newer_releases.len() as u32;
    let security_releases_behind =
        newer_releases.iter().filter(|(_, m)| !m.is_empty()).count() as u32;
    if newer_releases.len() > 50 {
        newer_releases.sort_by_key(|(_, m)| m.is_empty());
        newer_releases.truncate(50);
        newer_releases.sort_by(|a, b| b.0.version.cmp_precedence(&a.0.version));
    }
    Some(Updates {
        installed_version_yanked,
        latest_version,
        latest_release_date,
        releases_behind,
        security_releases_behind,
        newer_releases,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn evaluate_updates(input: &str, installed: &str) -> Option<Updates> {
        let inventory: Vec<_> = parse_all(input)
            .iter()
            .map(|r| Publication {
                tag_name: format!("v{}", r.version),
                draft: false,
                prerelease: false,
                published_at: Some(chrono::Utc::now()),
            })
            .collect();
        super::evaluate_updates(input, installed, &inventory)
    }

    #[test]
    fn only_published_tags_announce_updates() {
        let link = "https://github.com/wormation/wormation/compare/v0.57.0...v0.58.0";
        let notes = format!(
            "## 0.59.0\n## 0.58.0\n### Security\n- fixed\n## 0.57.0\n[0.58.0]: {link}\n[0.59.0]: https://github.com/wormation/wormation/compare/v0.58.0...v0.59.0"
        );
        let publication = |tag: &str| Publication {
            tag_name: tag.into(),
            draft: false,
            prerelease: false,
            published_at: Some("2026-12-22T13:00:00Z".parse().unwrap()),
        };
        let mut list = vec![
            publication("v0.57.0"),
            publication("0.58.0"),
            publication("v0.60.0-rc.1"),
            Publication {
                draft: true,
                ..publication("v0.58.0")
            },
            Publication {
                published_at: None,
                ..publication("v0.58.0")
            },
            Publication {
                prerelease: true,
                ..publication("v0.61.0")
            },
        ];
        let check = |list: &[Publication]| super::evaluate_updates(&notes, "0.57.0", list).unwrap();
        let current = check(&list);
        assert_eq!(current.latest_version.as_deref(), Some("0.57.0"));
        assert_eq!(current.releases_behind, 0);
        list.push(publication("v0.59.0"));
        let skipped = check(&list);
        assert_eq!(
            (skipped.releases_behind, skipped.security_releases_behind),
            (1, 0)
        );
        assert!(skipped.newer_releases[0].0.compare_url.is_none());
        list.extend([
            publication("v0.58.0"),
            publication("v0.58.0"),
            publication("v0.60.0"),
        ]);
        let backfill = check(&list);
        assert_eq!(
            (backfill.releases_behind, backfill.security_releases_behind),
            (3, 1)
        );
        assert_eq!(backfill.latest_release_date.as_deref(), Some("2026-12-22"));
        assert!(
            backfill.newer_releases[0]
                .0
                .summary
                .as_ref()
                .unwrap()
                .contains("unavailable")
        );
        assert_eq!(
            backfill.newer_releases[2].0.compare_url.as_deref(),
            Some(link)
        );
        for bad in [
            link.replace("github.com", "example.org"),
            link.replace("v0.57", "v0.59"),
            link.replace("v0.58", "v0.59"),
            format!("{link}?x"),
        ] {
            let result =
                super::evaluate_updates(&notes.replace(link, &bad), "0.57.0", &list).unwrap();
            assert!(result.newer_releases[2].0.compare_url.is_none());
        }
    }

    #[test]
    fn update_distance_and_channels() {
        let text = "## [Unreleased]\n## 0.16.0 [YANKED]\n## 0.15.0-rc.2\n## 0.15.0-rc.1\n## 0.14.0\n## v0.14.0\n## 0.13.1\n## 0.13.0\n## 0.12.1\n## 0.12.0 [YANKED]\n### Security\n- old";
        let u = evaluate_updates(text, "v0.12.0").unwrap();
        assert_eq!(u.releases_behind, 4);
        assert_eq!(u.latest_version.as_deref(), Some("0.14.0"));
        assert!(u.installed_version_yanked);
        assert_eq!(u.security_releases_behind, 0);
        for installed in ["0.14.0", "0.17.0"] {
            assert_eq!(
                evaluate_updates(text, installed).unwrap().releases_behind,
                0
            );
        }
        assert_eq!(
            evaluate_updates(&format!("{text}\n## 0.15.0"), "0.15.0-rc.1")
                .unwrap()
                .releases_behind,
            2
        );
        assert!(evaluate_updates(text, "bad").is_none());
        assert!(evaluate_updates("## [Unreleased]", "1.0.0").is_none());
    }

    #[test]
    fn security_matches_survive_truncation() {
        let mut text =
            String::from("## 1.0.1\n### Security fixes\n- one\n- two\n## 1.0.2\nSSRF\n### Fixed\n");
        let terms = [
            "CVE-2026-12345",
            "GHSA-xxxx-yyyy-zzzz",
            "CWE-79",
            "XSS",
            "SQL injection",
            "privilege escalation",
            "authentication bypass",
        ];
        for t in terms {
            text.push_str(&format!("- Fix {t}.\n"));
        }
        for n in 3..=60 {
            text.push_str(&format!("## 1.0.{n}\n"));
        }
        let u = evaluate_updates(&text, "1.0.0").unwrap();
        assert_eq!(
            (
                u.releases_behind,
                u.security_releases_behind,
                u.newer_releases.len()
            ),
            (60, 2, 50)
        );
        let matches = &u.newer_releases[49].1;
        assert_eq!(matches.len(), 2);
        assert!(matches.iter().all(|m| m.indicator.is_none()));
        assert!(
            u.newer_releases[48]
                .1
                .iter()
                .map(|m| m.indicator.as_deref().unwrap())
                .eq(["SSRF"].into_iter().chain(terms))
        );
        for r in parse_all(include_str!("../../../CHANGELOG.md")) {
            if r.version <= Version::new(0, 14, 0) {
                assert!(classify(&r).is_empty(), "{}", r.version);
            }
        }
    }

    const SAMPLE: &str = "## [Unreleased]\nfuture\n## v1.2.0\nInitial release.\n## [1.10.0] - 2026-01-02 [YANKED]\n### Added\n- one\n  two\n### Other\n* three\n## [1.11.0]\nnew\n## [v1.11.0-rc.1]\nrc\n[1.10.0]: https://example.org/diff\n[1.2.0]: javascript:bad";

    #[test]
    fn filters_and_preserves_structure() {
        let h = parse(SAMPLE, "v1.10.0");
        assert_eq!(h.availability, Availability::Available);
        assert_eq!(h.releases.len(), 2);
        let r = &h.releases[0];
        assert!(r.is_current && r.yanked);
        assert_eq!(r.release_date.as_deref(), Some("2026-01-02"));
        assert_eq!(r.compare_url.as_deref(), Some("https://example.org/diff"));
        assert_eq!(r.sections[0].items, ["one two"]);
        assert_eq!(r.sections[1].title, "Other");
        assert_eq!(r.sections[1].items, ["three"]);
        let old = &h.releases[1];
        assert_eq!(old.summary.as_deref(), Some("Initial release."));
        assert!(old.release_date.is_none() && old.compare_url.is_none() && !old.is_current);
    }

    #[test]
    fn respects_prerelease_precedence_and_missing_versions() {
        let h = parse(SAMPLE, "1.11.0-rc.1");
        assert_eq!(h.releases.len(), 3);
        assert!(h.releases[0].is_current);
        let partial = parse(SAMPLE, "1.11.0-beta.2");
        assert_eq!(partial.availability, Availability::Partial);
        assert_eq!(partial.releases.len(), 2);
        for (text, installed) in [
            ("", "1.0.0"),
            ("## [broken]", "1.0.0"),
            (SAMPLE, "bad"),
            (SAMPLE, "0.1.0"),
        ] {
            let h = parse(text, installed);
            assert_eq!(h.availability, Availability::Unavailable);
            assert!(h.releases.is_empty());
        }
    }

    #[test]
    fn workspace_release_is_documented() {
        let h = parse(
            include_str!("../../../CHANGELOG.md"),
            env!("CARGO_PKG_VERSION"),
        );
        assert_eq!(h.availability, Availability::Available);
        assert!(h.releases[0].is_current);
    }
}

//! Shared fixture for the live integration tests.
//!
//! **Never name a map by number.** Every live test here used to pin
//! `blooop/wayfinder` map `#1`, which quietly assumed that a map reaching its
//! destination would never happen — and when #1 was closed, six tests across
//! three files failed at once, none of them for a reason connected to what
//! they test. `fetch_map` refusing a closed map is *correct* (#28: a moved or
//! finished map must render nothing rather than the wrong issue), so the
//! failure was the fixture's fault, not the code's.
//!
//! **Never assert what the tracker holds, either.** The next version of this
//! fixture took the lowest-numbered open map and assumed it was a mature one,
//! with at least seven tickets on it. That held until the mature maps were all
//! finished and the lowest open one had two, and then every run was red with
//! nothing wrong in `wf`. So GitHub is asked twice instead: once by `wf`, and
//! once here, over REST endpoints and a parse that share no code with
//! `wf::fetch`. The tests compare the two answers, whatever they are.

// Each including binary uses a different part of this module, and dead-code
// analysis runs per binary — so anything used by only one of them would warn
// under CI's `-D warnings` in the other. The alternative is splitting the
// module by consumer, which is more files than the problem is worth.
#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Debug;
use std::future::Future;
use std::io::Write;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::Deserialize;
use tokio::sync::OnceCell;
use wf::model::{Cluster, MapId, Status, TicketType};

pub const THIS_REPO: &str = "blooop/wayfinder";

/// The most sub-issues `wf` reads off one map. Past it the read is partial by
/// design and `Cluster::truncated` says so, so there is no equality to assert.
pub const TICKET_PAGE: usize = 100;

/// Looked up once per test binary. The lookup is a ~2.5 s `gh api
/// search/issues`, and four tests in `live_streaming_startup` want the same
/// answer: without this they issue four concurrent searches at t=0, which is
/// enough contention to push the warm-start timing assertion in that file past
/// its budget about half the time. One search per binary, and the tests are
/// measuring what they claim to measure again.
static OPEN_MAPS: OnceCell<BTreeMap<MapId, usize>> = OnceCell::const_new();

/// Every open map on this repo and how many tickets GitHub says it has — from
/// the REST issue list, and already agreed with `wf`'s own search.
pub async fn open_maps() -> &'static BTreeMap<MapId, usize> {
    OPEN_MAPS
        .get_or_init(|| async {
            agree("the open maps", || async {
                let found = wf::fetch::find_maps(&[THIS_REPO.to_string()])
                    .await
                    .unwrap_or_else(|e| panic!("{}", search_failed(&format!("{e:#}"))));
                (github_open_maps().await.into_keys().collect(), found)
            })
            .await;
            github_open_maps().await
        })
        .await
}

/// The open map with the most tickets, and that count. `None` when the repo has
/// no open map: a tracker with everything finished is a valid tracker, and the
/// caller has nothing to fetch.
///
/// The fullest rather than the oldest, because what these tests can catch is
/// bounded by what is on the map they are given.
pub async fn a_live_map() -> Option<(MapId, usize)> {
    let fullest = open_maps().await.iter().max_by_key(|(_, count)| **count);
    if fullest.is_none() {
        not_exercised("fetching a map: this repo has no open one");
    }
    fullest.map(|(id, count)| (id.clone(), *count))
}

/// What a ticket is to these tests: the facts `wf` and GitHub must agree on.
#[derive(Debug, PartialEq, Eq)]
pub struct Facts {
    pub closed: bool,
    pub ticket_type: TicketType,
    pub blocked_by: BTreeSet<u64>,
}

/// A fetched map, reduced to the facts under comparison.
pub fn facts_of(map: &Cluster) -> BTreeMap<u64, Facts> {
    map.tickets
        .iter()
        .map(|t| {
            let facts = Facts {
                closed: t.status == Status::Done,
                ticket_type: t.ticket_type,
                blocked_by: t.blocked_by.iter().copied().collect(),
            };
            (t.number, facts)
        })
        .collect()
}

/// The same facts about the same map, by GitHub's REST answer.
pub async fn github_facts(id: &MapId) -> BTreeMap<u64, Facts> {
    let base = format!("repos/{}/issues", id.repo);
    let mut facts = BTreeMap::new();
    let tickets: Vec<RestIssue> =
        rest(&format!("{base}/{}/sub_issues?per_page=100", id.number)).await;
    for ticket in tickets {
        let blockers: Vec<RestIssue> = rest(&format!(
            "{base}/{}/dependencies/blocked_by?per_page=100",
            ticket.number
        ))
        .await;
        facts.insert(
            ticket.number,
            Facts {
                closed: ticket.state == "closed",
                // `wf`'s own label table, on labels it did not read. Which
                // label means which type is fixture-tested in `model::tests`;
                // that the labels arrive at all is what only a live run shows.
                ticket_type: TicketType::from_labels(ticket.labels.iter().map(|l| l.name.as_str())),
                blocked_by: blockers.iter().map(|b| b.number).collect(),
            },
        );
    }
    facts
}

/// Assert that GitHub's answer and `wf`'s are equal, `read` returning them in
/// that order, and hand back the agreed one.
///
/// Two reads are not one instant, and the search index trails the issues it
/// indexes: a merge that closes a ticket also starts this workflow. So a
/// disagreement is read again before it is believed. That forgives a tracker
/// in motion and nothing else — a `wf` that drops a ticket drops it every time.
pub async fn agree<T, F>(what: &str, mut read: impl FnMut() -> F) -> T
where
    T: Debug + PartialEq,
    F: Future<Output = (T, T)>,
{
    for _ in 0..3 {
        let (github, wf) = read().await;
        if github == wf {
            return wf;
        }
        tokio::time::sleep(Duration::from_secs(15)).await;
    }
    let (github, wf) = read().await;
    assert_eq!(github, wf, "{what}: GitHub says left, wf says right");
    wf
}

/// Say that a claim had nothing to be tested on today. The run stays green,
/// because an empty tracker is not a defect, but not silently.
///
/// Written to stderr directly, since libtest swallows what `eprintln!` prints
/// from a test that passes; `::warning::` makes Actions annotate the run.
pub fn not_exercised(what: &str) {
    let _ = writeln!(std::io::stderr(), "::warning::not exercised: {what}");
}

#[derive(Deserialize)]
struct RestIssue {
    number: u64,
    state: String,
    labels: Vec<RestLabel>,
    /// Present on a pull request, which the REST issue list also returns.
    pull_request: Option<serde_json::Value>,
    sub_issues_summary: Option<RestSummary>,
}

#[derive(Deserialize)]
struct RestLabel {
    name: String,
}

#[derive(Deserialize)]
struct RestSummary {
    total: usize,
}

async fn github_open_maps() -> BTreeMap<MapId, usize> {
    // The label spelled out, not `wf::fetch::MAP_LABEL`: borrowing the constant
    // would let a wrong one agree with itself.
    let path = format!("repos/{THIS_REPO}/issues?labels=wayfinder:map&state=open&per_page=100");
    let issues: Vec<RestIssue> = rest(&path).await;
    issues
        .into_iter()
        .filter(|issue| issue.pull_request.is_none())
        .map(|issue| {
            let count = issue.sub_issues_summary.map_or(0, |s| s.total);
            (MapId::new(THIS_REPO, issue.number), count)
        })
        .collect()
}

/// Every item of a paginated REST list.
async fn rest<T: DeserializeOwned>(path: &str) -> Vec<T> {
    let output = tokio::process::Command::new("gh")
        .args(["api", "--paginate", "--jq", ".[]", path])
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .expect("run `gh`");
    assert!(
        output.status.success(),
        "{}",
        rest_failed(path, String::from_utf8_lossy(&output.stderr).trim())
    );
    serde_json::Deserializer::from_slice(&output.stdout)
        .into_iter()
        .collect::<Result<_, _>>()
        .unwrap_or_else(|e| panic!("unexpected answer from `gh api {path}`: {e}"))
}

/// The panic message for a failed map search — with the reason it fails for
/// most often spelled out rather than left to be deduced from `gh`'s stderr.
///
/// Raised by the review of #94, which dropped the `~/.config/gh` mount: a
/// container's `gh` login now arrives as `GH_TOKEN`, forwarded by `dl`, so a
/// container brought up any other way (`devpod up` on its own, an editor's
/// devcontainer CLI) has no login at all — and the first thing that says so is
/// a live test failing on a `gh` error several layers down. The fix is to say
/// it here, where the failure surfaces, because that is where somebody is
/// actually reading.
///
/// It fires only on failure, never as a precondition check. A token that is
/// absent while everything works is not a problem worth a warning: on the host
/// `gh` reads its own keyring, and `GH_TOKEN` being unset there is the normal
/// case rather than a broken one.
pub fn search_failed(err: &str) -> String {
    match advice(has_token(), in_container()) {
        Some(advice) => format!("the map search failed: {err}\n\n{advice}"),
        None => format!("the map search failed: {err}"),
    }
}

/// The panic message for a failed read on GitHub's side of the comparison.
///
/// Separate from [`search_failed`] because the likely cause is different and so
/// is the fix: by the time this runs `wf`'s own search has answered, and a
/// search answers with an empty set rather than an error when the token is
/// valid but cannot see this repo. The REST read is where that turns into a
/// refusal, so this is where to say it.
fn rest_failed(path: &str, err: &str) -> String {
    let mut msg = format!("`gh api {path}` failed: {err}");
    if has_token() {
        msg.push_str(
            "\n\nA token is set, so this may be a token that cannot see this repository — \
             a fine-grained PAT without access to it, or a GITHUB_TOKEN scoped elsewhere.",
        );
    }
    msg
}

fn has_token() -> bool {
    ["GH_TOKEN", "GITHUB_TOKEN"]
        .iter()
        .any(|var| std::env::var_os(var).is_some_and(|v| !v.is_empty()))
}

/// Whether this is running inside a container, by the marker its runtime
/// leaves. Docker writes `/.dockerenv`; podman and anything else built on
/// libcontainer write `/run/.containerenv`. Checking only the first would give
/// a podman workspace the *host* advice, which is the one piece of advice that
/// is actively wrong there — a container has no keyring for `gh` to read.
fn in_container() -> bool {
    Path::new("/.dockerenv").exists() || Path::new("/run/.containerenv").exists()
}

/// What to tell somebody about a failed search, given the two facts that
/// change the answer. Split out from the environment it reads so the advice
/// can be asserted rather than assumed — a diagnostic nobody has seen render
/// is exactly the kind that turns out to say the wrong thing on the one day it
/// fires.
fn advice(has_token: bool, in_container: bool) -> Option<&'static str> {
    match (has_token, in_container) {
        // A token is present, so it is not the cause; `gh`'s own error is the
        // best thing available and adding to it would only bury it.
        (true, _) => None,
        // Inside a container the missing token *is* the story.
        (false, true) => Some(
            "GH_TOKEN is not set, and this is a container: `gh` has no login here. \
             `dl` forwards the host's token into every workspace it starts, so bring \
             this container up with `dl <checkout>` (see the Isolation section of \
             README.md), or export GH_TOKEN yourself before running the tests.",
        ),
        // On the host it is one candidate among several, and the usual answer
        // is a keyring `gh` can read perfectly well — so point at the check,
        // not at a variable that is normally and correctly unset.
        (false, false) => Some(
            "Neither GH_TOKEN nor GITHUB_TOKEN is set. On a host that is normal — \
             `gh` reads its own keyring — so check `gh auth status` first; these \
             tests need an authenticated `gh` and network.",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::advice;

    #[test]
    fn a_token_that_exists_is_not_blamed() {
        assert_eq!(advice(true, true), None);
        assert_eq!(advice(true, false), None);
    }

    #[test]
    fn a_tokenless_container_is_told_where_the_token_comes_from() {
        let msg = advice(false, true).expect("a tokenless container gets advice");
        assert!(msg.contains("dl"), "{msg}");
    }

    #[test]
    fn a_tokenless_host_is_sent_to_gh_auth_status_instead() {
        let msg = advice(false, false).expect("a tokenless host gets advice");
        assert!(msg.contains("gh auth status"), "{msg}");
        assert!(
            !msg.contains("container"),
            "host advice must not talk about containers: {msg}"
        );
    }
}

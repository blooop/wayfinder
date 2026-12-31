//! Integration test for the Build 3 accretion path against reality: this
//! very checkout is discovered from its git metadata, registered into a
//! throwaway cache, its map found via the one-shot label search, and the
//! map fetched. Needs network, an authenticated `gh`, and this test running
//! from inside the wayfinder checkout (`CARGO_MANIFEST_DIR`).

use std::path::Path;

use wf::projects::{discover_checkout, ProjectsCache};

mod common;

#[tokio::test]
#[ignore = "live: needs network, gh, and a blooop/wayfinder checkout"]
async fn registering_this_checkout_finds_and_fetches_its_map() {
    // Discover: this checkout's toplevel and origin-derived slug.
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let (toplevel, slug) = discover_checkout(here)
        .await
        .expect("this test must run inside the wayfinder checkout");
    assert_eq!(slug, "blooop/wayfinder");
    assert!(
        toplevel.join("Cargo.toml").exists(),
        "toplevel: {toplevel:?}"
    );

    // Register: the explicit-open act, into a throwaway cache file.
    let cache_file = std::env::temp_dir()
        .join(format!("wf-live-discovery-{}", std::process::id()))
        .join("projects.json");
    // Through the cache's one write seam, the way `wf` itself registers: there
    // is no way to hand it a cache to write, only an edit to make to the one on
    // disk.
    let (_, saved) = ProjectsCache::update(&cache_file, |cache| {
        cache.register(toplevel.clone(), slug.clone());
        true
    });
    saved.expect("save cache");
    let reloaded = ProjectsCache::load_or_default(&cache_file);
    assert_eq!(reloaded.repos(), vec![slug.clone()]);
    assert_eq!(reloaded.checkouts[0].path, toplevel);
    std::fs::remove_dir_all(cache_file.parent().unwrap()).ok();

    // Detect: one label search across the cached remotes finds every open map
    // (#50) — a repo can keep several open at once, and all of them must
    // survive rather than only the lowest-numbered. Which ones those are is
    // GitHub's to say and not this file's: pinning map #1 outlived the map, and
    // demanding "more than one" would only wait for the tracker to finish them.
    let github = common::open_maps().await;
    let maps = wf::fetch::find_maps(&reloaded.repos())
        .await
        .unwrap_or_else(|e| panic!("{}", common::search_failed(&format!("{e:#}"))));
    assert_eq!(
        maps,
        github.keys().cloned().collect(),
        "every open map must be found, not one per repo"
    );
    if maps.len() < 2 {
        common::not_exercised("several open maps on one repo: fewer than two are open");
    }

    // Render-ready: the discovered map fetches, with every ticket GitHub counts
    // on it. What each ticket says is `live_fetch`'s.
    let Some((map_id, tickets)) = common::a_live_map().await else {
        return;
    };
    let map = wf::fetch::fetch_map(&map_id)
        .await
        .unwrap_or_else(|e| panic!("fetch the discovered map {map_id:?}: {e:#}"));
    assert_eq!(map.tickets.len(), tickets.min(common::TICKET_PAGE));
}

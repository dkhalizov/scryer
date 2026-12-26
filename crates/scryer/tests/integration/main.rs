//! Every integration test of this crate, in one binary: each file in `tests/` is linked
//! on its own, and 27 links of the whole application took most of the test build. A test
//! that needs a process-wide setting of its own (an allocator) stays a file in `tests/`.
#![recursion_limit = "256"]

#[path = "../common/mod.rs"]
mod common;

mod integration_acquisition_walk_bench;
mod integration_dependency_hygiene;
mod integration_discovery_perf;
mod integration_download;
mod integration_graphql;
mod integration_import;
mod integration_indexer_clients;
mod integration_interactive_release_search;
mod integration_jobs;
mod integration_library_scan_progress;
mod integration_maintenance_rules;
mod integration_multi_indexer_urls;
mod integration_nab_requests;
mod integration_nab_upstream_formats;
mod integration_notifications;
mod integration_out_of_band_library_scan;
mod integration_pending_releases;
mod integration_plugins;
mod integration_post_processing;
mod integration_recycle_bin;
mod integration_rego;
mod integration_request_rules;
mod integration_search;
mod integration_search_containment;
mod integration_stack_probe;
mod integration_title_delete_bench;
mod integration_upcoming_episodes; // fork (P166)
mod integration_upgrade;

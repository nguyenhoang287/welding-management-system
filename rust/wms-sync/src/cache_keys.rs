//! How a request path becomes a cache key, and which cached reads a write makes
//! stale. A direct port of `WMS.Web.UI/Services/Sync/CacheKeys.cs` — the two
//! clients talk to the same server, so a write made on one must invalidate the
//! same answers on the other.
//!
//! <para>The two halves must agree: the key a read is stored under decides
//! whether the invalidation after a write can find it. A key that kept the query
//! string in a different order, or a prefix one segment too deep, is a cache that
//! serves yesterday's row after today's edit — and it fails silently, which is the
//! worst way to fail.</para>

/// The key for a GET: the path, with query parameters sorted so
/// `?page=2&status=Open` and `?status=Open&page=2` are the same entry rather
/// than two copies of it.
pub fn key_for(path: &str, query: Option<&str>) -> String {
    let combined = match query.filter(|q| !q.is_empty()) {
        Some(query) if path.contains('?') => format!("{path}&{}", query.trim_start_matches('?')),
        Some(query) => format!("{path}?{}", query.trim_start_matches('?')),
        None => path.to_string(),
    };
    crate::origin::request_key(&combined)
}

/// The cached prefixes a write to `path` makes stale.
///
/// <para>Returns prefixes rather than exact keys because a write changes the
/// detail AND every list that contains the row. `project_code` matters for writes
/// that go through a GLOBAL address (`PATCH /api/v1/drawings/12`), where the path
/// does not name the project whose cached register is now stale.</para>
pub fn invalidate_for(method: &str, path: &str, project_code: Option<&str>) -> Vec<String> {
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();

    // Drop the "/api/v1" prefix; the area is what comes after it.
    let segments = if segments.len() >= 2 && segments[0].eq_ignore_ascii_case("api") {
        &segments[2..]
    } else {
        &segments[..]
    };

    if segments.is_empty() {
        return Vec::new();
    }

    let area = segments[0].to_ascii_lowercase();
    let mut prefixes: Vec<String> = Vec::new();

    match area.as_str() {
        "projects" if segments.len() >= 3 => {
            // /projects/{code}/{collection}[/{id}] — nested QC import routes
            // need both collection and verb; a deeper id must stay out of the key.
            let code = segments[1];
            let collection_end = if segments.get(3).is_some_and(|s| s.ends_with(":import")) {
                4
            } else {
                3
            };
            let collection_path = segments[2..collection_end].join("/");
            let collection = collection_path.to_ascii_lowercase();
            prefixes.push(format!("/api/v1/projects/{code}/{collection_path}"));

            // The dashboard is an aggregate over several of this project's
            // reads. Any project-scoped write can move one of its numbers.
            prefixes.push(format!("/api/v1/projects/{code}/dashboard"));

            // The same collection is also readable at its global address; a
            // detail cached there is the same row.
            match collection.as_str() {
                "drawings" => prefixes.push("/api/v1/drawings".into()),
                "materials" => prefixes.push("/api/v1/materials".into()),
                "field-sets" => prefixes.push(format!("/api/v1/projects/{code}")),
                "weld-map-settings" => {
                    prefixes.push(format!("/api/v1/projects/{code}/weld-map-rows"))
                }
                "joint-production:record" | "joint-production:submit-batch" => {
                    // A stage verdict moves ONE joint's pipeline, which the screen
                    // reads through the joint-production LIST. The record path is
                    // never cached, so the write must name the list itself — and
                    // the read-only Weld Summary is a second view of that ledger.
                    prefixes.push(format!("/api/v1/projects/{code}/joint-production"));
                    prefixes.push(format!("/api/v1/projects/{code}/weld-summary"));
                }
                "materials:import" => {
                    prefixes.push(format!("/api/v1/projects/{code}/materials"));
                    prefixes.push("/api/v1/materials".into());
                }
                "drawings:import" => {
                    prefixes.push(format!("/api/v1/projects/{code}/drawings"));
                    prefixes.push("/api/v1/drawings".into());
                }
                "weld-map-rows:import" => {
                    prefixes.push(format!("/api/v1/projects/{code}/weld-map-rows"));
                    prefixes.push(format!("/api/v1/projects/{code}/qac-batches"));
                }
                "joint-stages:import" => {
                    prefixes.push(format!("/api/v1/projects/{code}/joint-production"));
                    prefixes.push(format!("/api/v1/projects/{code}/weld-summary"));
                }
                "qc/inspections:import" => {
                    prefixes.push(format!("/api/v1/projects/{code}/qc/inspections"));
                    prefixes.push(format!("/api/v1/projects/{code}/qc/joints"));
                    prefixes.push(format!("/api/v1/projects/{code}/qc/report"));
                    prefixes.push(format!("/api/v1/projects/{code}/qc-grid"));
                }
                // The QC writes live under the shared qc prefix, so the joint
                // summary is a cached read of that prefix. The workbook grids
                // are a sibling route, not a child of /qc/.
                "qc" | "amendments" => {
                    prefixes.push(format!("/api/v1/projects/{code}/qc-grid"));
                    // A QC result feeds the 104-column Data Control and the
                    // Weld Summary roll-up too, not only the evidence screen.
                    prefixes.push(format!("/api/v1/projects/{code}/data-control"));
                    prefixes.push(format!("/api/v1/projects/{code}/weld-summary"));
                }
                // A Data Control patch can touch the weld map, a request
                // header or a report document. Every view built over those
                // facts is stale, not only the 104-column grid.
                "data-control" | "data-control:import" | "rows:batch" => {
                    prefixes.push(format!("/api/v1/projects/{code}/data-control"));
                    prefixes.push(format!("/api/v1/projects/{code}/weld-summary"));
                    prefixes.push(format!("/api/v1/projects/{code}/weld-map-rows"));
                    prefixes.push(format!("/api/v1/projects/{code}/joint-production"));
                    prefixes.push(format!("/api/v1/projects/{code}/qc"));
                    prefixes.push(format!("/api/v1/projects/{code}/qc-grid"));
                }
                _ => {}
            }
        }
        "drawings" if project_code.is_some_and(|c| !c.is_empty()) => {
            let code = project_code.expect("checked above");
            prefixes.push("/api/v1/drawings".into());
            prefixes.push(format!("/api/v1/projects/{code}/drawings"));
        }
        "materials" if project_code.is_some_and(|c| !c.is_empty()) => {
            let code = project_code.expect("checked above");
            prefixes.push("/api/v1/materials".into());
            prefixes.push(format!("/api/v1/projects/{code}/materials"));
        }
        "projects" => {
            prefixes.push("/api/v1/projects".into());
        }
        "welders" => {
            // An attachment written under a welder is still an attachment read:
            // the detail screen caches that list separately from the profile.
            if path.to_ascii_lowercase().contains("/attachments") {
                prefixes.push("/api/v1/attachments".into());
            }
            prefixes.push("/api/v1/welders".into());
            // A certificate is created under its welder and shows in the
            // certificate register and the standing badge on the detail.
            prefixes.push("/api/v1/certificates".into());
            // The dashboard's company-wide alert counts read the certificate
            // register. Over-invalidating is safe; serving a stale expiry count
            // is not.
            prefixes.push("/api/v1/projects".into());
        }
        "certificates" | "certificates:import" => {
            prefixes.push("/api/v1/certificates".into());
            prefixes.push("/api/v1/welders".into());
            prefixes.push("/api/v1/projects".into());
        }
        "tasks" => {
            prefixes.push("/api/v1/tasks".into());
            prefixes.push("/api/v1/projects".into());
        }
        "notifications" => prefixes.push("/api/v1/notifications".into()),
        "attachments" => {
            prefixes.push("/api/v1/attachments".into());
            // WelderDetail reads attachments beside the welder/certificate. The
            // write path cannot always reveal the parent, so drop both details.
            prefixes.push("/api/v1/welders".into());
            prefixes.push("/api/v1/certificates".into());
        }
        other => prefixes.push(format!("/api/v1/{other}")),
    }

    // The prefix set does not depend on the verb today; kept for the signature so
    // a future POST-only rule has a place to live.
    let _ = method;
    prefixes
}

/// The cache key prefix that a change-feed entity name invalidates.
pub fn invalidate_for_entity(entity: &str, project_code: Option<&str>) -> Vec<String> {
    let name = entity.to_ascii_lowercase();
    let project = project_code.filter(|code| !code.trim().is_empty());

    match name.as_str() {
        "drawing" => match project {
            None => vec!["/api/v1/drawings".into()],
            Some(code) => vec![
                "/api/v1/drawings".into(),
                format!("/api/v1/projects/{code}/drawings"),
            ],
        },
        "material_item" | "material" => match project {
            None => vec!["/api/v1/materials".into()],
            Some(code) => vec![
                "/api/v1/materials".into(),
                format!("/api/v1/projects/{code}/materials"),
            ],
        },
        "weld_map_row" | "qac_import_batch" => match project {
            None => Vec::new(),
            Some(code) => vec![
                format!("/api/v1/projects/{code}/weld-map-rows"),
                format!("/api/v1/projects/{code}/qac-batches"),
                format!("/api/v1/projects/{code}/weld-summary"),
                format!("/api/v1/projects/{code}/data-control"),
                format!("/api/v1/projects/{code}/qc"),
                format!("/api/v1/projects/{code}/qc-grid"),
                format!("/api/v1/projects/{code}/joint-production"),
                format!("/api/v1/projects/{code}/dashboard"),
            ],
        },
        "joint_stage_event" => match project {
            None => Vec::new(),
            Some(code) => vec![
                format!("/api/v1/projects/{code}/joint-production"),
                format!("/api/v1/projects/{code}/weld-summary"),
                format!("/api/v1/projects/{code}/dashboard"),
            ],
        },
        "qc_inspection"
        | "qc_inspection_result"
        | "qc_inspection_defect"
        | "qc_repair"
        | "qc_hold_event"
        | "qc_job_approval"
        | "qc_inspection_result_amendment"
        | "qc_ndt_request"
        | "report_document"
        | "report_document_joint"
        | "joint"
        | "spool"
        | "joint_ndt_requirement"
        | "qc_import_batch" => match project {
            None => Vec::new(),
            Some(code) => vec![
                format!("/api/v1/projects/{code}/qc"),
                format!("/api/v1/projects/{code}/qc-grid"),
                format!("/api/v1/projects/{code}/data-control"),
                format!("/api/v1/projects/{code}/weld-summary"),
            ],
        },
        "field_set" | "weld_map_settings" => match project {
            None => Vec::new(),
            Some(code) => vec![format!("/api/v1/projects/{code}")],
        },
        "welder" => vec!["/api/v1/welders".into()],
        // The workforce rows are READ under the welder they belong to, so the
        // only prefix that reaches every one of those cache keys is the root.
        "welder_employment" | "availability_block" | "training_record" => {
            vec!["/api/v1/welders".into()]
        }
        "certificate" => vec![
            "/api/v1/certificates".into(),
            "/api/v1/welders".into(),
            "/api/v1/projects".into(),
        ],
        "task" => vec!["/api/v1/tasks".into(), "/api/v1/projects".into()],
        "attachment" => vec![
            "/api/v1/attachments".into(),
            "/api/v1/welders".into(),
            "/api/v1/certificates".into(),
        ],
        "project" => vec!["/api/v1/projects".into()],
        other => vec![format!("/api/v1/{other}")],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_order_does_not_create_a_second_cache_entry() {
        assert_eq!(
            key_for("/api/v1/welders", Some("page=2&status=Open")),
            key_for("/api/v1/welders", Some("status=Open&page=2"))
        );
    }

    #[test]
    fn a_welder_write_drops_the_roster_and_the_certificate_register() {
        let prefixes = invalidate_for("POST", "/api/v1/welders", None);
        assert!(prefixes.contains(&"/api/v1/welders".to_string()));
        assert!(prefixes.contains(&"/api/v1/certificates".to_string()));
        // The dashboard's company-wide counts read the certificate register.
        assert!(prefixes.contains(&"/api/v1/projects".to_string()));
    }

    #[test]
    fn a_stage_record_named_the_list_it_changes_not_the_record_path() {
        let prefixes = invalidate_for(
            "POST",
            "/api/v1/projects/SAMPLE/joint-production:record",
            None,
        );
        assert!(prefixes.contains(&"/api/v1/projects/SAMPLE/joint-production".to_string()));
        // The record path itself is never a cache key, so its own prefix must not
        // be the only thing returned.
        assert!(
            !prefixes
                .iter()
                .any(|p| p.contains(":record") && !p.contains("joint-production"))
        );
    }

    #[test]
    fn a_global_material_write_names_the_project_register_too() {
        let prefixes = invalidate_for("PATCH", "/api/v1/materials/12", Some("P-1"));
        assert!(prefixes.contains(&"/api/v1/materials".to_string()));
        assert!(prefixes.contains(&"/api/v1/projects/P-1/materials".to_string()));
    }

    #[test]
    fn qc_writes_drop_the_project_prefix_that_holds_the_summary() {
        let prefixes = invalidate_for("POST", "/api/v1/projects/P-1/qc/inspections/7:result", None);
        assert!(prefixes.contains(&"/api/v1/projects/P-1/qc".to_string()));
    }

    #[test]
    fn a_ndt_report_drops_the_sheet_the_summary_and_the_evidence_reads() {
        let prefixes = invalidate_for("POST", "/api/v1/projects/P-1/qc/inspections:record", None);
        for view in ["qc", "qc-grid", "data-control", "weld-summary"] {
            assert!(
                prefixes.contains(&format!("/api/v1/projects/P-1/{view}")),
                "missing {view}: {prefixes:?}"
            );
        }
    }

    #[test]
    fn a_data_control_patch_drops_every_view_over_the_same_joint() {
        let prefixes = invalidate_for("PATCH", "/api/v1/projects/P-1/data-control/rows", None);
        for view in [
            "data-control",
            "weld-summary",
            "weld-map-rows",
            "joint-production",
            "qc",
        ] {
            assert!(
                prefixes.contains(&format!("/api/v1/projects/P-1/{view}")),
                "missing {view}: {prefixes:?}"
            );
        }
    }

    #[test]
    fn qc_import_drops_every_qc_read_prefix() {
        let prefixes = invalidate_for("POST", "/api/v1/projects/P-1/qc/inspections:import", None);
        assert!(prefixes.contains(&"/api/v1/projects/P-1/qc/inspections".to_string()));
        assert!(prefixes.contains(&"/api/v1/projects/P-1/qc/joints".to_string()));
        assert!(prefixes.contains(&"/api/v1/projects/P-1/qc/report".to_string()));
    }

    #[test]
    fn qc_job_approval_change_feed_drops_the_qc_prefix() {
        for (entity, views) in [
            ("qc_job_approval", &["qc"][..]),
            (
                "weld_map_row",
                &["data-control", "weld-map-rows", "joint-production"][..],
            ),
            ("report_document", &["data-control", "qc-grid"][..]),
        ] {
            let prefixes = invalidate_for_entity(entity, Some("P-1"));
            for view in views {
                assert!(prefixes.contains(&format!("/api/v1/projects/P-1/{view}")));
            }
        }
    }

    #[test]
    fn attachment_changes_drop_the_welder_and_certificate_details() {
        for prefixes in [
            invalidate_for("POST", "/api/v1/welders/7/attachments", None),
            invalidate_for_entity("attachment", None),
        ] {
            assert!(prefixes.contains(&"/api/v1/attachments".to_string()));
            assert!(prefixes.contains(&"/api/v1/welders".to_string()));
            assert!(prefixes.contains(&"/api/v1/certificates".to_string()));
        }
    }

    #[test]
    fn a_certificate_in_the_change_feed_drops_every_dashboard_answer() {
        let prefixes = invalidate_for_entity("certificate", None);
        assert!(prefixes.contains(&"/api/v1/projects".to_string()));
    }
}

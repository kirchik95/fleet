use super::{
    Language, MAX_TEMPLATES, Notice, Operation, Outcome, TaskTemplate, editor, list, perform,
    save_block, storage,
};

fn template(name: &str) -> TaskTemplate {
    TaskTemplate {
        name: name.into(),
        host: "studio".into(),
        group: Some("home".into()),
        cwd: "~/private-folder".into(),
        sync_local_dir: Some("/developer".into()),
        locks: vec!["resource".into()],
        exclusive: false,
        bg: true,
        command: Some("cargo test".into()),
    }
}

#[test]
fn template_search_uses_only_visible_labels() {
    let mut row = template("Сборка");
    for lang in [Language::En, Language::Ru] {
        for query in ["", "сбор", "diO", "HOME"] {
            assert!(list::matches(&row, &query.to_lowercase(), lang));
        }
        for query in ["private", "developer", "resource", "cargo"] {
            assert!(!list::matches(&row, query, lang));
        }
    }
    row.host = "auto".into();
    assert!(list::matches(&row, "авто", Language::Ru));
}

#[test]
fn copy_names_remain_unique_with_long_unicode_names_and_multiple_digits() {
    for lang in [Language::En, Language::Ru] {
        let name = "ю".repeat(storage::MAX_NAME_CHARS);
        let mut rows = vec![template(&name)];
        for _ in 1..MAX_TEMPLATES {
            let copy = editor::copy_name(&name, &rows, lang);
            assert_eq!(copy.chars().count(), storage::MAX_NAME_CHARS);
            assert!(save_block(&rows, &template(&copy), None, lang).is_none());
            rows.push(template(&copy));
        }
        assert!(save_block(&rows, &template("new"), None, lang).is_some());
        assert!(save_block(&rows, &rows[0], Some(0), lang).is_none());
        assert!(save_block(&rows, &rows[1], Some(0), lang).is_some());
        assert!(save_block(&rows, &template("new"), Some(0), lang).is_none());
        assert!(save_block(&rows, &template("TOKEN=secret"), Some(0), lang).is_some());
    }
}

#[test]
fn demo_rejects_oversize_libraries_even_when_the_individual_rows_are_valid() {
    let rows = (0..MAX_TEMPLATES)
        .map(|index| {
            let mut item = template(&format!("item-{index}"));
            item.cwd = "a".repeat(8192);
            item.command = Some("b".repeat(8192));
            assert!(item.valid());
            item
        })
        .collect();
    assert!(matches!(
        perform(None, &[], Operation::Write(rows)),
        Outcome::Error(Notice::TooLarge)
    ));
}

#[test]
fn template_worker_aliases_resolve_only_to_a_unique_catalog_entry() {
    let hosts = [
        fleet_core::HostConfig {
            name: "Mac mini".into(),
            display_name: "Студия".into(),
            aliases: vec!["build".into(), "shared".into()],
            ssh: "builder@local".into(),
            ..Default::default()
        },
        fleet_core::HostConfig {
            name: "studio".into(),
            aliases: vec!["shared".into()],
            ..Default::default()
        },
    ];
    for field in [" Mac Mini ", "СТУДИЯ", "BUILD", "builder@local"] {
        assert_eq!(
            editor::worker_name(field, "other", &hosts).as_deref(),
            Some("Mac mini")
        );
    }
    assert_eq!(
        editor::worker_name("Auto", "other", &hosts).as_deref(),
        Some("auto")
    );
    assert_eq!(
        editor::worker_name("Mac mini", "Mac mini", &[]).as_deref(),
        Some("Mac mini")
    );
    for field in ["shared", "", "unknown"] {
        assert!(editor::worker_name(field, "other", &hosts).is_none());
    }
}

//! Snapshot -> edit -> diff -> restore against copies of real saves.
//! Set USM_TEST_JSAB / USM_TEST_BROTATO to real files to include them;
//! otherwise a generated JSON save is used.

use std::path::{Path, PathBuf};
use usm_lib::saves::{self, Edit, FieldUpdate};
use usm_lib::{diff, plugin, snapshot};

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("usm-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn slash(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

fn flow(game_toml: &str, file: &Path, save_id: &str, field: &str, new_value: &str) {
    let game = plugin::parse("test", game_toml).unwrap();
    let id = game.manifest.id.clone();
    let original = std::fs::read(file).unwrap();

    let first = snapshot::take(&game, "manual", "start").unwrap().expect("first snapshot");
    assert!(snapshot::take(&game, "manual", "again").unwrap().is_none(), "no-op snapshot must be skipped");

    let loaded = saves::load(&game, save_id, file).unwrap();
    assert_eq!(loaded.lossless, Some(true), "{:?}", loaded.lossless_note);

    let res = saves::write(&game, save_id, file, Edit::Fields {
        updates: vec![FieldUpdate { path: field.into(), value: new_value.into() }],
    }).unwrap();
    assert!(res.backup.is_none(), "state was already snapshotted, backup should be skipped");
    let after = saves::load(&game, save_id, file).unwrap();
    let got = after.fields.iter().find(|f| f.key == field).unwrap().value.clone();
    assert_eq!(got.as_deref(), Some(new_value));

    let live = snapshot::live_files(&game).unwrap();
    let at_first = snapshot::files_at(&id, &first.id).unwrap();
    let d = diff::sets(&game, &at_first, &live);
    assert_eq!(d.len(), 1);
    let text_save = after.kind == "text";
    let changes = match &d[0].changes {
        Some(c) => c,
        None if text_save => &vec![],
        None => panic!("structural diff"),
    };
    if !text_save {
        assert_eq!(changes.len(), 1, "{:?}", changes.iter().map(|c| &c.path).collect::<Vec<_>>());
        let norm = |p: &str| p.replace('[', ".").replace(']', "").trim_start_matches('.').to_string();
        assert_eq!(norm(&changes[0].path), norm(field));
    }

    let (backup, n) = snapshot::restore(&game, &first.id).unwrap();
    assert_eq!(n, 1);
    assert!(backup.is_some(), "edited state must be snapshotted before restore");
    assert_eq!(std::fs::read(file).unwrap(), original, "restore must give back the exact bytes");

    let kinds: Vec<String> = snapshot::list(&id, 10).unwrap().into_iter().map(|s| s.kind).collect();
    assert_eq!(kinds, ["pre-restore", "manual"]);
}

#[test]
fn json_save_flow() {
    let data = temp("data");
    std::env::set_var("USM_DATA_DIR", &data);
    let dir = temp("brotato");
    let file = dir.join("save_v3_0.json");
    match std::env::var("USM_TEST_BROTATO") {
        Ok(src) => std::fs::copy(src, &file).map(|_| ()).unwrap(),
        Err(_) => std::fs::write(&file, r#"{"data":{"enemies_killed":175028,"id":76561197960287930},"v":0.25}"#).unwrap(),
    }
    let toml = format!(
        "id = \"t-brotato\"\nname = \"T\"\n[[save]]\nid = \"progress\"\nlabel = \"P\"\npaths = [\"{}/save_v3_*.json\"]\npipeline = [\"utf8\", \"json\"]\n[[save.field]]\nlabel = \"Kills\"\npath = \"data.enemies_killed\"\ntype = \"int\"\n",
        slash(&dir)
    );
    flow(&toml, &file, "progress", "data.enemies_killed", "999999");
    if std::env::var("USM_TEST_BROTATO").is_err() {
        // 64-bit ids must survive an edit untouched
        assert!(std::fs::read_to_string(&file).unwrap().contains("76561197960287930"));
    }
}

#[test]
fn jsab_save_flow() {
    let Ok(src) = std::env::var("USM_TEST_JSAB") else { return };
    let data = temp("data-jsab");
    std::env::set_var("USM_DATA_DIR", &data);
    let dir = temp("jsab");
    let file = dir.join("JSBSave_SaveData");
    std::fs::copy(src, &file).unwrap();
    let toml = format!(
        "id = \"t-jsab\"\nname = \"T\"\n[[save]]\nid = \"savedata\"\nlabel = \"S\"\npaths = [\"{}/JSBSave_SaveData\"]\npipeline = [\"dotnet_string\", \"utf8\", \"jsab_json\"]\n[[save.field]]\nlabel = \"Deaths\"\npath = \"metaStats.numPlayerDeath\"\ntype = \"int\"\n",
        slash(&dir)
    );
    flow(&toml, &file, "savedata", "metaStats.numPlayerDeath", "12345");
}

/// Runs the flow with a plugin from the plugins repository (path in
/// `USM_PLUGINS_DIR`), its paths pointed at a temp copy of a real save.
fn builtin_flow(env: &str, plugin: &str, file_name: &str, save_id: &str, field: &str, value: &str) {
    let (Ok(src), Ok(plugins)) = (std::env::var(env), std::env::var("USM_PLUGINS_DIR")) else { return };
    let tag = plugin.trim_end_matches(".toml");
    std::env::set_var("USM_DATA_DIR", temp(&format!("data-{tag}")));
    let dir = temp(tag);
    let file = dir.join(file_name);
    std::fs::copy(src, &file).unwrap();
    let text = std::fs::read_to_string(format!("{plugins}/{plugin}")).unwrap();
    let mut game: toml::Table = toml::from_str(&text).unwrap();
    game.insert("id".into(), format!("t-{tag}").into());
    for s in game["save"].as_array_mut().unwrap() {
        let s = s.as_table_mut().unwrap();
        // only the save under test points at the copy; others find nothing
        let name = if s["id"].as_str() == Some(save_id) { file_name } else { "no-such-file" };
        let pattern = format!("{}/{name}", slash(&dir));
        s.insert("paths".into(), toml::Value::Array(vec![pattern.into()]));
    }
    let toml = toml::to_string(&game).unwrap();
    flow(&toml, &file, save_id, field, value);
}

#[test]
fn hollow_knight_flow() {
    builtin_flow("USM_TEST_HK", "hollow-knight.toml", "user1.dat", "slots", "playerData.geo", "99999");
}

#[test]
fn cuphead_flow() {
    builtin_flow("USM_TEST_CUPHEAD", "cuphead.toml", "cuphead_player_data_v1_slot_0.sav", "slots", "inventories.playerOne.money", "42");
}

#[test]
fn deltarune_flow() {
    builtin_flow("USM_TEST_DELTARUNE", "deltarune.toml", "filech2_0", "chapter2", "10", "999");
}

#[test]
fn undertale_flow() {
    builtin_flow("USM_TEST_UNDERTALE", "undertale.toml", "file0", "saves", "10", "999");
}

#[test]
fn stardew_flow() {
    // the farm file name must match the plugin's <Name>_<digits> pattern
    builtin_flow("USM_TEST_STARDEW", "stardew-valley.toml", "Farm_123", "farms", r"<money>(\d+)</money>", "54321");
}

/// Editing the decoded bytes of a checksummed save writes a fresh checksum.
#[test]
fn decoded_bytes_edit_redoes_checksum() {
    use base64::Engine;
    let b64 = base64::engine::general_purpose::STANDARD;
    std::env::set_var("USM_DATA_DIR", temp("data-bytes"));
    let dir = temp("bytes");
    let file = dir.join("s.dat");
    let toml = format!(
        "id = \"t-bytes\"\nname = \"T\"\n[[save]]\nid = \"s\"\nlabel = \"S\"\npaths = [\"{}/s.dat\"]\npipeline = [{{ codec = \"crc32\", skip = 2 }}]\n",
        slash(&dir)
    );
    let game = plugin::parse("test", &toml).unwrap();
    let (_, pipe) = game.save("s").unwrap();
    std::fs::write(&file, pipe.encode(usm_lib::codec::Data::Bytes(b"HDabc".to_vec()), None).unwrap()).unwrap();

    let loaded = saves::load(&game, "s", &file).unwrap();
    assert_eq!(loaded.kind, "bytes");
    assert_eq!(b64.decode(loaded.decoded_base64.unwrap()).unwrap(), b"HDabc");

    saves::write(&game, "s", &file, Edit::Bytes { base64: b64.encode(b"HDxyz") }).unwrap();
    let raw = std::fs::read(&file).unwrap();
    assert_eq!(&raw[..5], b"HDxyz");
    // the trailer was redone, so the file still decodes
    let again = saves::load(&game, "s", &file).unwrap();
    assert_eq!(again.decode_error, None);
    assert_eq!(b64.decode(again.decoded_base64.unwrap()).unwrap(), b"HDxyz");
}

#[test]
fn notes_and_pins() {
    std::env::set_var("USM_DATA_DIR", temp("data-notes"));
    let dir = temp("notes");
    let file = dir.join("s.json");
    std::fs::write(&file, "{\"n\":0}").unwrap();
    let toml = format!(
        "id = \"t-notes\"\nname = \"T\"\n[[save]]\nid = \"s\"\nlabel = \"S\"\npaths = [\"{}/s.json\"]\npipeline = [\"utf8\", \"json\"]\n",
        slash(&dir)
    );
    let game = plugin::parse("test", &toml).unwrap();
    let first = snapshot::take(&game, "manual", "first").unwrap().unwrap();
    assert_eq!((first.note.as_deref(), first.pinned), (None, false));

    let s = snapshot::set_meta("t-notes", &first.id, Some("  before the boss \n"), true).unwrap();
    assert_eq!((s.note.as_deref(), s.pinned), (Some("before the boss"), true));
    // identical state is still deduped, and the note doesn't count as a change
    assert!(snapshot::take(&game, "manual", "same").unwrap().is_none());

    for n in 1..=3 {
        std::fs::write(&file, format!("{{\"n\":{n}}}")).unwrap();
        snapshot::take(&game, "manual", &format!("n{n}")).unwrap().unwrap();
    }
    // limit 2 gives the two newest plus the pinned first one
    let labels: Vec<String> = snapshot::list("t-notes", 2).unwrap().into_iter().map(|s| s.label).collect();
    assert_eq!(labels, ["n3", "n2", "first"]);

    let cleared = snapshot::set_meta("t-notes", &first.id, Some(""), false).unwrap();
    assert_eq!((cleared.note, cleared.pinned), (None, false));
    assert_eq!(snapshot::list("t-notes", 2).unwrap().len(), 2);
}

/// Every plugin in the plugins repository (`USM_PLUGINS_DIR`) still loads.
#[test]
fn catalog_plugins_parse() {
    let Ok(dir) = std::env::var("USM_PLUGINS_DIR") else { return };
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.extension().is_some_and(|x| x == "toml") {
            let text = std::fs::read_to_string(&p).unwrap();
            if let Err(err) = plugin::parse("t", &text) {
                panic!("{}: {err:#}", p.display());
            }
        }
    }
}

#[test]
fn export_import_restore() {
    use usm_lib::archive;
    std::env::set_var("USM_DATA_DIR", temp("data-zip"));
    // under {home} itself: the temp dir can be an 8.3 short path on CI
    let rel = format!(".usm-test-zip-{}", std::process::id());
    let dir = dirs_home().join(&rel);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("Farm_1")).unwrap();
    let file = dir.join("Farm_1").join("Farm_1");
    std::fs::write(&file, "<SaveGame><money>500</money></SaveGame>").unwrap();
    let toml = format!(
        "id = \"t-zip\"\nname = \"T\"\n[[save]]\nid = \"farms\"\nlabel = \"F\"\npaths = [\"{{home}}/{}/*/*_*[0-9]\"]\npipeline = [\"utf8\"]\n",
        rel
    );
    let game = plugin::parse("test", &toml).unwrap();
    let first = snapshot::take(&game, "manual", "rich").unwrap().unwrap();
    let zip = dir.join("export.zip");
    assert_eq!(archive::export(&game, &first.id, &zip).unwrap(), 1);

    // the same state again is not a new snapshot
    assert!(archive::import(&game, &zip).unwrap().is_none());

    std::fs::write(&file, "<SaveGame><money>1</money></SaveGame>").unwrap();
    snapshot::take(&game, "manual", "poor").unwrap().unwrap();
    let imported = archive::import(&game, &zip).unwrap().expect("imported snapshot");
    assert_eq!(imported.kind, "imported");
    assert!(imported.label.starts_with("Imported: rich ("), "{}", imported.label);
    snapshot::restore(&game, &imported.id).unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "<SaveGame><money>500</money></SaveGame>");

    // an export for another game is refused
    let other = plugin::parse("test", &toml.replace("t-zip", "t-zip-other")).unwrap();
    assert!(archive::import(&other, &zip).unwrap_err().to_string().contains("is for `t-zip`"));
    let _ = std::fs::remove_dir_all(&dir);
}

fn dirs_home() -> PathBuf {
    PathBuf::from(std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).unwrap())
}

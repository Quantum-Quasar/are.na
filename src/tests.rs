use super::*;

#[test]
fn later_pages_keep_blocks_and_channels_with_the_same_id() {
    let block = serde_json::from_str::<Entry>(r#"{"id":1032,"type":"Image","title":"Image block"}"#).unwrap();
    let channel = serde_json::from_str::<Entry>(r#"{"id":1032,"type":"Channel","slug":"worldmaking","title":"Worldmaking"}"#).unwrap();
    let mut entries = Vec::new();
    let mut seen = HashSet::new();
    append_unique(&mut entries, &mut seen, vec![block.clone()]);
    append_unique(&mut entries, &mut seen, vec![channel, block]);
    assert_eq!(entries.iter().map(Entry::title).collect::<Vec<_>>(), ["Image block", "Worldmaking"]);
}

#[test]
fn browser_helper_receives_one_url_and_no_arena_token() {
    let url = arena::web_url("https://example.test/watch?a=1&b=2").unwrap();
    let command = browser_command("xdg-open", &url);
    assert_eq!(command.get_args().collect::<Vec<_>>(), [url.as_str()]);
    assert!(command.get_envs().any(|(key, value)| key == "ARENA_ACCESS_TOKEN" && value.is_none()));
}

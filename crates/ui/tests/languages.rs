//! Whatever is said in Chinese is said in English too.
#[test]
fn nothing_is_only_in_chinese() {
    fn walk(d: &std::path::Path, bad: &mut Vec<String>) {
        for e in std::fs::read_dir(d).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() { walk(&p, bad); } else if p.extension().is_some_and(|x| x == "rs") { bad.extend(qingqi::lang::unpaired(&std::fs::read_to_string(&p).unwrap()).into_iter().map(|(n, t)| format!("{}:{n}: {t}", p.display()))); }
        }
    }
    let mut bad = vec![];
    for d in ["src", "../core/src"] { walk(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(d), &mut bad); }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

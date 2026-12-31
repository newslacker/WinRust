//! Use the same per-user marker convention as the other folder menu options.
//! Other Explorer windows see the choice on their next drag without a restart.
fn marker() -> std::path::PathBuf {
    crate::listing::mixed_marker().with_file_name("move-across-drives")
}

pub(crate) fn enabled() -> bool {
    marker().is_file()
}

pub(crate) fn toggle() {
    crate::listing::flip_marker(&marker());
}

// Run only with a fresh, isolated APPDATA and an empty test root on another volume.
#[test]
#[ignore = "requires disposable folders on two real volumes"]
fn disposable_cross_volume_drag() {
    use crate::{drop_effect, sh};
    use std::{fs, path::PathBuf};
    let root = PathBuf::from(std::env::var_os("WINRUST_DROP_TEST_ROOT").unwrap());
    let dest = PathBuf::from(std::env::var_os("WINRUST_DROP_TEST_DEST").unwrap());
    assert_eq!(root.join("profile"), PathBuf::from(std::env::var_os("APPDATA").unwrap()));
    assert_ne!(root.components().next(), dest.components().next());
    fs::create_dir(&root).unwrap();
    fs::create_dir(&dest).unwrap();
    sh::init();
    assert!(!enabled());
    toggle();
    assert!(enabled());
    for (name, keys, moving) in [("folder", 0, true), ("control", 8, false), ("disabled", 0, false)] {
        if name == "disabled" { toggle(); assert!(!enabled()); }
        let src = root.join(name);
        fs::create_dir(&src).unwrap();
        fs::write(src.join("proof.txt"), name).unwrap();
        let paths = std::slice::from_ref(&src);
        let op = match drop_effect::choose(keys, 3, paths, &dest) {
            1 => sh::Op::Copy,
            2 => sh::Op::Move,
            _ => panic!("unexpected drag effect"),
        };
        assert!(matches!(sh::fileop(std::ptr::null_mut(), op, paths, &dest), sh::Outcome::Done));
        assert_eq!(fs::read_to_string(dest.join(name).join("proof.txt")).unwrap(), name);
        assert_eq!(src.exists(), !moving);
        for folder in [src, dest.join(name)] {
            if folder.exists() {
                fs::remove_file(folder.join("proof.txt")).unwrap();
                fs::remove_dir(folder).unwrap();
            }
        }
    }
    fs::remove_dir(dest).unwrap();
    fs::remove_dir(root.join("profile/rust-explorer")).unwrap();
    fs::remove_dir(root.join("profile")).unwrap();
    fs::remove_dir(root).unwrap();
}

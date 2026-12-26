//! The setup in every language. Apart from the other tests because the language is one for the whole program.

use fwcore::canvas::Canvas;
use fwcore::menukeys::Key;
use fwcore::settings::{Bus, Disk, Host, Settings};
use fwcore::setup::{Action, Entry, Info, Setup, days, draw_logo, draw_menu, draw_notice};
use i18n::Lang;

fn setup(language: Lang) -> Setup {
    i18n::set(language);
    let disks = vec![Disk { bus: Bus::Sata, read_only: false, connected: true, size: 64 << 30, name: "disk0.img".into() }];
    let host = Host { name: "Windows 11".into(), language, memory_max_mib: 11904, cpus_max: 12, can_virtualize: true, ..Default::default() };
    let info = Info { version: "1.0".into(), cpu: "AMD Ryzen 5 7600 6-Core Processor".into(), amd: true, revoked: 443 };
    let entry = |id: &str, title: &str| Entry { id: id.into(), title: title.into(), place: format!("{} 1", i18n::firmware::tr("Disco")) };
    let mut s = Setup::new(Settings { disks, ..Default::default() }, host, info, vec![entry("0:auto", "Windows"), entry("0:b", "Debian")], 0, [1; 16]);
    s.set_clock(days(2026, 12, 25) * 86_400);
    s
}

/// `SETUP_SHOTS=<folder>` writes the screens as pictures to look at.
#[test]
fn every_language() {
    let shots = std::env::var_os("SETUP_SHOTS").map(std::path::PathBuf::from);
    let mut pages = Vec::new();
    for l in Lang::ALL {
        let mut c = Canvas::new(1280, 720);
        let mut s = setup(l);
        let save = |c: &Canvas, name: &str| {
            if let Some(dir) = &shots {
                let mut out = format!("P5 {} {} 255\n", c.width, c.height).into_bytes();
                out.extend(c.pixels.iter().map(|p| *p as u8));
                std::fs::write(dir.join(format!("{}-{name}.pgm", l.code())), out).unwrap();
            }
        };
        let mut page = String::new();
        for tab in 0..5 {
            page += &s.text(true);
            s.draw(&mut c);
            save(&c, &format!("{tab}"));
            s.key(Key::Right);
        }
        s.key(Key::F9);
        s.draw(&mut c);
        save(&c, "ask");
        // The first letter of "yes" is an answer in each language.
        let yes = i18n::firmware::tr("Sí").chars().next().unwrap().to_ascii_lowercase();
        assert_eq!(s.key(Key::Char(yes)), Action::None);
        assert!(!s.text(false).contains('['), "{l:?}");
        draw_menu(&mut c, &[], 0, Some(3), None, true);
        draw_logo(&mut c, true);
        draw_notice(&mut c, "x", "y", &[]);
        assert!(!pages.contains(&page));
        pages.push(page);
    }
    // Choosing one in the setup shows at once: the language is the first row that can be changed.
    let mut s = setup(Lang::Es);
    for k in [Key::Enter, Key::Down, Key::Down, Key::Enter] {
        s.key(k);
    }
    assert_eq!((s.settings.language, i18n::current()), (Some(Lang::En), Lang::En));
    assert!(s.text(true).contains("2026-12-25"), "{}", s.text(true));
}

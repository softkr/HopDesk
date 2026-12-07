//! Renders the launcher in representative states to PNG files for design review.
//!
//! `cargo test screenshots -- --ignored` (needs a GPU); images go to `$HOPDESK_SHOTS`
//! or `target/screenshots`.

use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui;
use egui_kittest::Harness;
use uuid::Uuid;

use super::sessions::{Sessions, State};
use super::{Launcher, Nav, theme};
use crate::profile::{JumpHost, Profile, ProfileStore, Protocol, Target, Vpn};

fn profile(name: &str, jump: &str, target: &str, user: &str, key: bool) -> Profile {
    Profile {
        id: Uuid::new_v4(),
        name: name.into(),
        protocol: Protocol::Rdp,
        use_jump: true,
        jump: JumpHost {
            host: jump.into(),
            port: 22,
            user: "ubuntu".into(),
            key_path: key.then(|| PathBuf::from("/Users/me/.ssh/id_ed25519")),
        },
        vpn: None,
        target: Target {
            host: target.into(),
            port: 3389,
            user: user.into(),
            domain: (user == "hong").then(|| "CORP".into()),
            key_path: None,
        },
        width: 1920,
        height: 1080,
        display: crate::profile::DisplayMode::Fixed,
    }
}

fn sample() -> Vec<Profile> {
    vec![
        profile("사무실 PC", "bastion.example.com", "10.0.0.5", "hong", true),
        profile("빌드 서버", "jump.dev.example.com", "10.20.1.14", "Administrator", false),
        profile("Lab Windows 11", "bastion.example.com", "192.168.40.21", "tester", true),
    ]
}

fn out_dir() -> PathBuf {
    let dir = std::env::var_os("HOPDESK_SHOTS")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/screenshots"));
    std::fs::create_dir_all(&dir).expect("create screenshot dir");
    dir
}

fn harness(launcher: Launcher, dark: bool) -> Harness<'static, Launcher> {
    Harness::builder()
        .with_size(egui::Vec2::new(980.0, 680.0))
        .with_pixels_per_point(1.5)
        .with_theme(if dark { egui::Theme::Dark } else { egui::Theme::Light })
        .with_max_steps(8)
        .wgpu()
        .with_context_setup(|ctx| {
            ctx.add_font_provider(Arc::new(egui_system_font_provider::SystemFontProvider::new()));
            theme::apply(ctx);
        })
        .build_ui_state(|ui, launcher: &mut Launcher| launcher.draw(ui), launcher)
}

fn shot(harness: &mut Harness<'_, Launcher>, name: &str) {
    for _ in 0..4 {
        harness.step();
    }
    let image = harness.render().expect("render");
    let path = out_dir().join(format!("{name}.png"));
    image.save(&path).expect("save png");
    eprintln!("wrote {}", path.display());
}

#[test]
#[ignore = "design review; needs a GPU"]
fn screenshots() {
    // 1. First run
    let mut h = harness(Launcher::with_store(ProfileStore::default(), Sessions::default()), false);
    shot(&mut h, "01-empty");

    // 2. Detail, idle
    let profiles = sample();
    let ids: Vec<Uuid> = profiles.iter().map(|p| p.id).collect();
    let sessions = Sessions::default();
    sessions.set_for_test(ids[2], State::Connected, vec![]);
    let mut h = harness(Launcher::with_store(ProfileStore::from_profiles(profiles.clone()), sessions.clone()), false);
    shot(&mut h, "02-detail-idle");

    // 3. Connecting (dark)
    sessions.set_for_test(ids[0], State::Remote, vec!["INFO SSH jump host authenticated".into()]);
    let mut h = harness(Launcher::with_store(ProfileStore::from_profiles(profiles.clone()), sessions.clone()), true);
    shot(&mut h, "03-connecting-dark");

    // 4. Failure
    let info = Sessions::failure_for_test("jump host authentication failed", &State::Ssh);
    sessions.set_for_test(
        ids[0],
        State::Failed(info),
        vec![
            "INFO hopdesk::tunnel: Connecting to SSH jump host host=bastion.example.com port=22".into(),
            "Error: jump host authentication failed".into(),
        ],
    );
    let mut h = harness(Launcher::with_store(ProfileStore::from_profiles(profiles.clone()), sessions.clone()), false);
    shot(&mut h, "04-failed");

    // 5. Connected
    sessions.set_for_test(ids[0], State::Connected, vec![]);
    let samples: Vec<(f64, f64)> = (0..45).map(|i| (4.0e6 + 3.0e6 * (f64::from(i) * 0.4).sin(), 3.0e5 + 2.0e5 * (f64::from(i) * 0.9).cos())).collect();
    sessions.set_traffic_for_test(ids[0], &samples);
    sessions.set_latency_for_test(ids[0], std::time::Duration::from_micros(12_400));
    let mut h = harness(Launcher::with_store(ProfileStore::from_profiles(profiles.clone()), sessions.clone()), true);
    shot(&mut h, "05-connected-dark");
    let mut h = harness(Launcher::with_store(ProfileStore::from_profiles(profiles.clone()), sessions.clone()), false);
    shot(&mut h, "05-connected");

    // AI settings: a provider's API, and a server of one's own (dark)
    for (name, server, dark) in [
        ("18-ai-settings", false, false),
        ("19-ai-settings-server-dark", true, true),
    ] {
        let store = ProfileStore::from_profiles(profiles.clone());
        let form = super::ai_settings::AiForm::for_screenshot(&store, server);
        let mut h = harness(Launcher::with_store(store, sessions.clone()), dark);
        h.state_mut().view = super::View::Settings(Box::new(form));
        shot(&mut h, name);
    }
    // AI off (자동 실행 greyed out), and deleting the key asks first
    let store = ProfileStore::from_profiles(profiles.clone());
    let form = super::ai_settings::AiForm::for_screenshot(&store, false).off_and_confirming_delete();
    let mut h = harness(Launcher::with_store(store, sessions.clone()), false);
    h.state_mut().view = super::View::Settings(Box::new(form));
    shot(&mut h, "20-ai-settings-off-confirm");

    // 6. New connection form after a save attempt with missing fields
    let mut h = harness(Launcher::with_store(ProfileStore::from_profiles(profiles.clone()), Sessions::default()), false);
    h.state_mut().apply_nav(Nav::New);
    h.step();
    let ctx = h.ctx.clone();
    h.state_mut().save(&ctx);
    shot(&mut h, "06-new-errors");
    h.set_size(egui::Vec2::new(760.0, 520.0));
    shot(&mut h, "06b-new-narrow");

    // 7. Edit existing (dark)
    let mut h = harness(Launcher::with_store(ProfileStore::from_profiles(profiles), Sessions::default()), true);
    h.state_mut().apply_nav(Nav::Edit(ids[0]));
    shot(&mut h, "07-edit-dark");
    // At the narrowest window, the widest choice row (with its icons) still fits.
    h.set_size(egui::Vec2::new(760.0, 520.0));
    shot(&mut h, "07b-edit-narrow-dark");

    // 8. Direct connection (no jump host): detail while connecting, then the edit form
    let mut direct = profile("집 PC", "", "pc.example.com", "hong", false);
    direct.use_jump = false;
    let direct_id = direct.id;
    let sessions = Sessions::default();
    sessions.set_for_test(direct_id, State::Remote, vec![]);
    let mut h = harness(Launcher::with_store(ProfileStore::from_profiles(vec![direct]), sessions), false);
    shot(&mut h, "08-direct-connecting");
    h.state_mut().apply_nav(Nav::Edit(direct_id));
    shot(&mut h, "09-direct-edit");

    // SSH terminal profile: detail while connected (dark), then its edit form
    let mut ssh = profile("빌드 서버 셸", "bastion.example.com", "10.20.1.30", "ubuntu", false);
    ssh.protocol = Protocol::Ssh;
    ssh.target.port = 22;
    ssh.target.domain = None;
    ssh.target.key_path = Some(PathBuf::from("/Users/me/.ssh/id_ed25519"));
    let ssh_id = ssh.id;
    let sessions = Sessions::default();
    sessions.set_for_test(ssh_id, State::Connected, vec![]);
    let mut h = harness(Launcher::with_store(ProfileStore::from_profiles(vec![ssh.clone()]), sessions), true);
    shot(&mut h, "12-ssh-connected-dark");
    // Without the jump host, so the SSH target section is in view.
    ssh.use_jump = false;
    let mut h = harness(Launcher::with_store(ProfileStore::from_profiles(vec![ssh]), Sessions::default()), true);
    h.state_mut().apply_nav(Nav::Edit(ssh_id));
    shot(&mut h, "13-ssh-edit-dark");

    // VNC without the jump host: detail with the unencrypted warning, then its edit form
    let mut vnc = profile("디자인 Mac", "", "mac.example.com", "", false);
    vnc.protocol = Protocol::Vnc;
    vnc.use_jump = false;
    vnc.target.port = 5900;
    vnc.target.domain = None;
    let vnc_id = vnc.id;
    let mut h = harness(Launcher::with_store(ProfileStore::from_profiles(vec![vnc]), Sessions::default()), false);
    shot(&mut h, "14-vnc-direct");
    h.state_mut().apply_nav(Nav::Edit(vnc_id));
    shot(&mut h, "15-vnc-direct-edit");

    // Built-in VPN: detail while connecting, then its edit form
    let mut vpn = profile("연구소 PC", "", "10.8.0.5", "hong", false);
    vpn.use_jump = false;
    vpn.vpn = Some(Vpn {
        endpoint: "vpn.example.com:51820".into(),
        addresses: vec!["10.8.0.2".parse().expect("address")],
        peer_public_key: "AgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgI=".into(),
        keepalive: Some(25),
    });
    let vpn_id = vpn.id;
    let sessions = Sessions::default();
    sessions.set_for_test(vpn_id, State::Ssh, vec![]);
    let mut h = harness(Launcher::with_store(ProfileStore::from_profiles(vec![vpn.clone()]), sessions), false);
    shot(&mut h, "16-vpn-connecting");
    let mut h = harness(Launcher::with_store(ProfileStore::from_profiles(vec![vpn]), Sessions::default()), false);
    h.state_mut().apply_nav(Nav::Edit(vpn_id));
    shot(&mut h, "17-vpn-edit");

    // 10. Update offered in the sidebar
    let h_launcher = Launcher::with_store(ProfileStore::from_profiles(sample()), Sessions::default());
    h_launcher.set_update_state(super::UpdateState::Available(crate::update::Release::for_test("0.1.4")));
    let mut h = harness(h_launcher, false);
    shot(&mut h, "10-update-available");
}

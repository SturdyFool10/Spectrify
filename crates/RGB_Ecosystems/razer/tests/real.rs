//! Read-only look at whatever Razer hardware and daemon this machine really has. Changes nothing; passes on a machine
//! with no Razer devices (and says so).

#[cfg(target_os = "linux")]
#[tokio::test]
async fn enumerate_the_real_machine() {
    let found = razer::enumerate(&razer::Bus::Session).await;
    if found.is_empty() {
        eprintln!("no Razer devices here");
        return;
    }
    for d in &found {
        eprintln!("  {d}");
    }
    // every device has a name, and anything the daemon lists says how it is laid out or that it is one colour
    assert!(found.iter().all(|d| !d.name.is_empty()));
    for d in found.iter().filter(|d| d.source == razer::Source::OpenRazer) {
        assert!(d.controllable && d.serial.is_some());
        if let Some((c, r)) = d.grid {
            assert!(c >= 1 && r >= 1 && c * r <= 512, "{d}");
        }
    }
}

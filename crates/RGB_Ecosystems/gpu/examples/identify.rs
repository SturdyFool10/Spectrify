//! Read-only: does an ENE lighting chip answer at 0x67 on each card's lighting bus, and what is it? `cargo run -p gpu --example identify`
use gpu::smbus::I2cDev;

fn main() {
    for card in gpu::pci::scan(std::path::Path::new("/sys"), std::path::Path::new("/dev")) {
        for bus in card.lighting_buses() {
            let Ok(mut dev) = I2cDev::open(&bus.dev.to_string_lossy()) else { continue };
            for addr in [0x67u8] {
                match gpu::ene::probe(&mut dev, addr) {
                    Ok(true) => match gpu::ene::identify(&mut dev, addr) {
                        Ok(i) => {
                            println!("{} {}: ENE chip at 0x{addr:02X} on {}", card.slot, card.ids(), bus.dev.display());
                            println!("  firmware \"{}\", {} LEDs, direct colour register 0x{:04X}, known firmware: {}", i.version, i.leds, i.direct_reg, gpu::ene::layout_for(&i.version).is_some());
                            println!("  config table: {}", i.config.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" "));
                            println!("  direct flag: {:?}", gpu::ene::read_direct(&mut dev, addr));
                        }
                        Err(e) => println!("{}: ENE identity matched but reading its name failed: {e}", card.slot),
                    },
                    Ok(false) => println!("{}: address 0x{addr:02X} answers but is not an ENE chip", card.slot),
                    Err(e) => println!("{}: probe error {e}", card.slot),
                }
            }
        }
    }
}

//! Read-only: shows what each lighting bus of each card answers at the Aura GPU addresses. `cargo run -p gpu --example probe`
use gpu::smbus::{I2cDev, Smbus};

fn main() {
    for card in gpu::pci::scan(std::path::Path::new("/sys"), std::path::Path::new("/dev")) {
        println!("{} {}", card.slot, card.ids());
        for bus in card.buses.iter() {
            let lighting = card.lighting_buses().iter().any(|b| b.index == bus.index);
            println!("  i2c-{} \"{}\"{}", bus.index, bus.name, if lighting { "  <- lighting bus" } else { "" });
        }
        for bus in card.lighting_buses() {
            let mut dev = match I2cDev::open(&bus.dev.to_string_lossy()) {
                Ok(d) => d,
                Err(e) => {
                    println!("  cannot open {}: {e}", bus.dev.display());
                    continue;
                }
            };
            for addr in [0x29u8, 0x2A] {
                let mut r = |reg| match dev.read_byte(addr, reg) {
                    Ok(v) => format!("0x{v:02X}"),
                    Err(e) => format!("error: {e}"),
                };
                println!("  {} address 0x{addr:02X}: reg 0x20 = {}, reg 0x21 = {}", bus.dev.display(), r(0x20), r(0x21));
            }
        }
    }
}

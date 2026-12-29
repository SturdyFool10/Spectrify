//! Read-only: which addresses answer a byte read on each card's lighting bus. `cargo run -p gpu --example scan`
use gpu::smbus::{I2cDev, Smbus};

fn main() {
    for card in gpu::pci::scan(std::path::Path::new("/sys"), std::path::Path::new("/dev")) {
        for bus in card.lighting_buses() {
            let Ok(mut dev) = I2cDev::open(&bus.dev.to_string_lossy()) else { continue };
            println!("{} {} on {} ({}):", card.slot, card.ids(), bus.dev.display(), bus.name);
            let mut found = Vec::new();
            for addr in 0x08u8..=0x77 {
                if let Ok(v) = dev.read_byte(addr, 0x00) {
                    found.push((addr, v));
                }
            }
            if found.is_empty() {
                println!("  no address answered");
            }
            for (addr, v) in found {
                // the first bytes of the register file, to tell chips apart
                let regs: Vec<String> = (0u8..8).map(|r| dev.read_byte(addr, r).map_or("--".into(), |v| format!("{v:02x}"))).collect();
                println!("  0x{addr:02X} answers (reg 0 = 0x{v:02X}); regs 0..8: {}", regs.join(" "));
            }
        }
    }
}

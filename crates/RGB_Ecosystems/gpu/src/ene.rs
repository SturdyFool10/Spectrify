//! ENE SMBus lighting controllers: the chip behind ASUS TUF and Strix graphics cards (RTX 30/40/50, Radeon RX 9070), ASUS Aura boards and
//! many RAM kits. The protocol is OpenRGB's `ENESMBusController`.
//!
//! The chip has a 16-bit register space behind SMBus: a register is selected by writing its byte-swapped address as a word to command `0x00`,
//! then read through command `0x81` or written through `0x01` (colour runs through the block command `0x03`, three bytes at a time). A real
//! ENE answers the **identity pattern**: registers `0xA0..=0xAF` read `0x00..=0x0F`. Probing only reads those, plus the Micron check (RAM from
//! Micron answers the pattern but is not a lighting chip).
//!
//! Direct control sets the "direct" register to 1 and writes the direct colour registers (red, **blue**, green per LED); the chip's own
//! effect and its stored colours are untouched, so giving the lighting back is writing the direct register to what it was. The *save*
//! command (`0xAA`) is never written.

use crate::smbus::Smbus;
use std::io;

/// Where ENE graphics-card controllers sit.
pub const ADDRESSES: [u8; 1] = [0x67];
pub const REG_DEVICE_NAME: u16 = 0x1000;
pub const REG_MICRON_CHECK: u16 = 0x1030;
pub const REG_CONFIG_TABLE: u16 = 0x1C00;
pub const REG_DIRECT: u16 = 0x8020;
pub const REG_APPLY: u16 = 0x80A0;
const COLORS_DIRECT_V1: u16 = 0x8000;
const COLORS_DIRECT_V2: u16 = 0x8100;
const APPLY: u8 = 0x01;
/// Bytes per SMBus colour block on this interface.
const BLOCK: usize = 3;

fn select(bus: &mut dyn Smbus, addr: u8, reg: u16) -> io::Result<()> {
    bus.write_word(addr, 0x00, reg.swap_bytes())
}

pub fn read_reg(bus: &mut dyn Smbus, addr: u8, reg: u16) -> io::Result<u8> {
    select(bus, addr, reg)?;
    bus.read_byte(addr, 0x81)
}

pub fn write_reg(bus: &mut dyn Smbus, addr: u8, reg: u16, value: u8) -> io::Result<()> {
    select(bus, addr, reg)?;
    bus.write_byte(addr, 0x01, value)
}

fn write_block(bus: &mut dyn Smbus, addr: u8, reg: u16, data: &[u8]) -> io::Result<()> {
    select(bus, addr, reg)?;
    if bus.write_block(addr, 0x03, data).is_err() {
        // a bus without block support takes the bytes one at a time, the register auto-incrementing
        for &b in data {
            bus.write_byte(addr, 0x01, b)?;
        }
    }
    Ok(())
}

/// Whether an ENE lighting controller answers at `addr` (reads only).
pub fn probe(bus: &mut dyn Smbus, addr: u8) -> io::Result<bool> {
    // the address must answer a read at all
    if bus.read_byte(addr, 0x00).is_err() {
        return Ok(false);
    }
    for i in 0xA0u8..0xB0 {
        if bus.read_byte(addr, i)? != i - 0xA0 {
            return Ok(false);
        }
    }
    let mut micron = Vec::with_capacity(16);
    for i in 0..16 {
        micron.push(read_reg(bus, addr, REG_MICRON_CHECK + i)?);
    }
    Ok(micron.split(|&b| b == 0).next() != Some(b"Micron".as_slice()))
}

/// What the chip says it is, and how its colours are laid out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Info {
    pub version: String,
    pub leds: usize,
    pub direct_reg: u16,
    pub config: [u8; 64],
}

/// `(direct colour register, config offset of the LED count)` for a firmware name, ported from OpenRGB's table. `None` for firmware it does not know.
pub fn layout_for(version: &str) -> Option<(u16, usize)> {
    Some(match version {
        "LED-0116" | "DIMM_LED-0102" | "DIMM_LED-0103" | "AUMA0-E8K4-0101" => (COLORS_DIRECT_V1, 0x02),
        "AUDA0-E6K5-0101" | "AUMA0-E6K5-0106" | "AUMA0-E6K5-0105" | "AUMA0-E6K5-0104" | "ROG STRIX ARION" => (COLORS_DIRECT_V2, 0x02),
        "AUMA0-E6K5-0107" | "AUMA0-E6K5-1111" | "AUMA0-E6K5-1107" | "AUMA0-E6K5-0008" | "AUMA0-E6K5-1113" | "AUMA0-E6K5-1114" | "AUMA0-E6K5-1110" => (COLORS_DIRECT_V2, 0x03),
        _ => return None,
    })
}

/// Reads the chip's name and configuration table (reads only).
pub fn identify(bus: &mut dyn Smbus, addr: u8) -> io::Result<Info> {
    let mut name = [0u8; 16];
    for (i, b) in name.iter_mut().enumerate() {
        *b = read_reg(bus, addr, REG_DEVICE_NAME + i as u16)?;
    }
    let version = String::from_utf8_lossy(name.split(|&b| b == 0).next().unwrap_or(&[])).into_owned();
    let mut config = [0u8; 64];
    for (i, b) in config.iter_mut().enumerate() {
        *b = read_reg(bus, addr, REG_CONFIG_TABLE + i as u16)?;
    }
    let (direct_reg, count_at) = layout_for(&version).unwrap_or((COLORS_DIRECT_V1, 0x02));
    let leds = if layout_for(&version).is_some() { config[count_at] as usize } else { 0 };
    Ok(Info { version, leds, direct_reg, config })
}

/// The chip's "direct" flag, to give back.
pub fn read_direct(bus: &mut dyn Smbus, addr: u8) -> io::Result<u8> {
    read_reg(bus, addr, REG_DIRECT)
}

pub fn set_direct(bus: &mut dyn Smbus, addr: u8, direct: u8) -> io::Result<()> {
    write_reg(bus, addr, REG_DIRECT, direct)?;
    write_reg(bus, addr, REG_APPLY, APPLY)
}

/// The colour bytes the chip wants: red, blue, green per LED.
pub fn wire_colours(colours: &[[u8; 3]]) -> Vec<u8> {
    colours.iter().flat_map(|c| [c[0], c[2], c[1]]).collect()
}

pub fn write_colours(bus: &mut dyn Smbus, addr: u8, info: &Info, colours: &[[u8; 3]]) -> io::Result<()> {
    let mut bytes = wire_colours(colours);
    bytes.resize(info.leds * 3, 0);
    for (n, chunk) in bytes.chunks(BLOCK).enumerate() {
        write_block(bus, addr, info.direct_reg + (n * BLOCK) as u16, chunk)?;
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod fake {
    use super::*;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    /// An ENE chip: the identity pattern, a name and config table in its 16-bit register space, and a log of what is written.
    #[derive(Clone)]
    pub struct Ene {
        pub addr: u8,
        pub regs: Arc<Mutex<HashMap<u16, u8>>>,
        pub selected: Arc<Mutex<u16>>,
        pub log: Arc<Mutex<Vec<(u16, u8)>>>,
        pub no_block: bool,
        pub micron: bool,
    }

    impl Ene {
        pub fn new(addr: u8, version: &str, leds: u8) -> Ene {
            let mut regs = HashMap::new();
            for (i, b) in version.bytes().enumerate() {
                regs.insert(REG_DEVICE_NAME + i as u16, b);
            }
            let count_at = layout_for(version).map_or(2, |l| l.1);
            regs.insert(REG_CONFIG_TABLE + count_at as u16, leds);
            regs.insert(REG_DIRECT, 0);
            Ene { addr, regs: Arc::new(Mutex::new(regs)), selected: Arc::new(Mutex::new(0)), log: Default::default(), no_block: false, micron: false }
        }

        fn put(&self, v: u8) {
            let mut sel = self.selected.lock().unwrap();
            self.regs.lock().unwrap().insert(*sel, v);
            self.log.lock().unwrap().push((*sel, v));
            *sel += 1;
        }
    }

    impl Smbus for Ene {
        fn read_byte(&mut self, addr: u8, reg: u8) -> io::Result<u8> {
            if addr != self.addr {
                return Err(io::Error::from_raw_os_error(5));
            }
            Ok(match reg {
                0xA0..=0xAF => reg - 0xA0,
                0x81 => {
                    if self.micron && (REG_MICRON_CHECK..REG_MICRON_CHECK + 6).contains(&*self.selected.lock().unwrap()) {
                        b"Micron"[(*self.selected.lock().unwrap() - REG_MICRON_CHECK) as usize]
                    } else {
                        *self.regs.lock().unwrap().get(&*self.selected.lock().unwrap()).unwrap_or(&0)
                    }
                }
                _ => 0xFF,
            })
        }
        fn write_byte(&mut self, addr: u8, reg: u8, value: u8) -> io::Result<()> {
            assert_eq!((addr, reg), (self.addr, 0x01));
            self.put(value);
            Ok(())
        }
        fn write_word(&mut self, addr: u8, reg: u8, value: u16) -> io::Result<()> {
            assert_eq!((addr, reg), (self.addr, 0x00));
            *self.selected.lock().unwrap() = value.swap_bytes();
            Ok(())
        }
        fn write_block(&mut self, addr: u8, reg: u8, data: &[u8]) -> io::Result<()> {
            assert_eq!((addr, reg), (self.addr, 0x03));
            if self.no_block {
                return Err(io::Error::from_raw_os_error(95));
            }
            data.iter().for_each(|&b| self.put(b));
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::Ene;
    use super::*;

    #[test]
    fn a_chip_with_the_identity_pattern_is_an_ene_and_micron_ram_is_not() {
        let mut ok = Ene::new(0x67, "AUMA0-E6K5-0107", 3);
        assert!(probe(&mut ok, 0x67).unwrap());
        assert!(!probe(&mut ok, 0x68).unwrap(), "an address that does not answer");
        let mut micron = Ene::new(0x67, "AUMA0-E6K5-0107", 3);
        micron.micron = true;
        assert!(!probe(&mut micron, 0x67).unwrap());
        assert!(ok.log.lock().unwrap().is_empty(), "probing writes nothing to the chip (only register selects)");
    }

    #[test]
    fn the_name_and_led_count_come_from_the_chip_per_firmware() {
        let info = identify(&mut Ene::new(0x67, "AUMA0-E6K5-0107", 5), 0x67).unwrap();
        assert_eq!((info.version.as_str(), info.leds, info.direct_reg), ("AUMA0-E6K5-0107", 5, 0x8100));
        let v1 = identify(&mut Ene::new(0x67, "AUMA0-E8K4-0101", 8), 0x67).unwrap();
        assert_eq!((v1.leds, v1.direct_reg), (8, 0x8000));
        let unknown = identify(&mut Ene::new(0x67, "SOMETHING-NEW", 8), 0x67).unwrap();
        assert_eq!(unknown.leds, 0, "firmware not in the table is not driven");
    }

    #[test]
    fn colours_go_out_as_red_blue_green_in_blocks_of_three_and_the_direct_flag_is_given_back() {
        let mut chip = Ene::new(0x67, "AUMA0-E6K5-0107", 2);
        let info = identify(&mut chip, 0x67).unwrap();
        assert_eq!(read_direct(&mut chip, 0x67).unwrap(), 0);
        chip.log.lock().unwrap().clear();
        set_direct(&mut chip, 0x67, 1).unwrap();
        write_colours(&mut chip, 0x67, &info, &[[255, 128, 0], [1, 2, 3]]).unwrap();
        {
            let regs = chip.regs.lock().unwrap();
            let at = |r: u16| regs[&r];
            assert_eq!([at(0x8100), at(0x8101), at(0x8102)], [255, 0, 128], "red, blue, green");
            assert_eq!([at(0x8103), at(0x8104), at(0x8105)], [1, 3, 2]);
            assert_eq!(at(REG_DIRECT), 1);
        }
        set_direct(&mut chip, 0x67, 0).unwrap();
        assert_eq!(chip.regs.lock().unwrap()[&REG_DIRECT], 0);
        assert!(chip.log.lock().unwrap().iter().all(|w| w.1 != 0xAA || w.0 != REG_APPLY), "the save command is never written");
    }

    #[test]
    fn a_bus_without_block_writes_gets_the_bytes_one_at_a_time() {
        let mut chip = Ene::new(0x67, "AUMA0-E6K5-0107", 1);
        chip.no_block = true;
        let info = identify(&mut chip, 0x67).unwrap();
        write_colours(&mut chip, 0x67, &info, &[[9, 8, 7]]).unwrap();
        let regs = chip.regs.lock().unwrap();
        assert_eq!([regs[&0x8100], regs[&0x8101], regs[&0x8102]], [9, 7, 8]);
    }
}

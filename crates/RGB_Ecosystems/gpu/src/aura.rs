//! ASUS Aura GPU lighting: the controller on ASUS Strix, TUF and Dual graphics cards, a single RGB zone behind an SMBus chip at address `0x29`
//! or `0x2A` (the protocol of OpenRGB's `AsusAuraGPUController`).
//!
//! A real controller says so: registers `0x20` and `0x21` read `0x15 0x89`. Probing only ever reads those two registers. Colours are three
//! registers (`0x04`..`0x06`) and the mode is one (`0x07`; 1 is static). A fourth, `0x0E`, "applies and saves", and on some cards that is a
//! write to flash, so **it is never written here**: the colour registers are written directly (OpenRGB's *Direct* mode), and on disconnect
//! the registers read at connect are written back.

use crate::smbus::Smbus;
use std::io;

pub const ADDRESSES: [u8; 2] = [0x29, 0x2A];
const REG_MAGIC_HIGH: u8 = 0x20;
const REG_MAGIC_LOW: u8 = 0x21;
const MAGIC: u16 = 0x1589;
const REG_RED: u8 = 0x04;
const REG_GREEN: u8 = 0x05;
const REG_BLUE: u8 = 0x06;
const REG_MODE: u8 = 0x07;
pub const MODE_STATIC: u8 = 1;

/// Whether an Aura GPU controller answers at `addr` (two register reads).
pub fn probe(bus: &mut dyn Smbus, addr: u8) -> io::Result<bool> {
    let high = bus.read_byte(addr, REG_MAGIC_HIGH)?;
    let low = bus.read_byte(addr, REG_MAGIC_LOW)?;
    Ok(u16::from_be_bytes([high, low]) == MAGIC)
}

/// What the controller was showing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    pub mode: u8,
    pub colour: [u8; 3],
}

pub fn read_state(bus: &mut dyn Smbus, addr: u8) -> io::Result<State> {
    Ok(State { mode: bus.read_byte(addr, REG_MODE)?, colour: [bus.read_byte(addr, REG_RED)?, bus.read_byte(addr, REG_GREEN)?, bus.read_byte(addr, REG_BLUE)?] })
}

pub fn write_colour(bus: &mut dyn Smbus, addr: u8, c: [u8; 3]) -> io::Result<()> {
    bus.write_byte(addr, REG_RED, c[0])?;
    bus.write_byte(addr, REG_GREEN, c[1])?;
    bus.write_byte(addr, REG_BLUE, c[2])
}

pub fn write_mode(bus: &mut dyn Smbus, addr: u8, mode: u8) -> io::Result<()> {
    bus.write_byte(addr, REG_MODE, mode)
}

/// Takes the lighting for the host: static mode, so the colour registers are what is shown.
pub fn take_control(bus: &mut dyn Smbus, addr: u8) -> io::Result<()> {
    write_mode(bus, addr, MODE_STATIC)
}

/// Gives the card back what it was showing at connect.
pub fn restore(bus: &mut dyn Smbus, addr: u8, state: State) -> io::Result<()> {
    write_colour(bus, addr, state.colour)?;
    write_mode(bus, addr, state.mode)
}

#[cfg(test)]
pub(crate) mod fake {
    use super::*;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    /// A register file behind one address, recording every write.
    #[derive(Clone, Default)]
    pub struct Chip {
        pub regs: Arc<Mutex<HashMap<(u8, u8), u8>>>,
        pub writes: Arc<Mutex<Vec<(u8, u8, u8)>>>,
        /// Addresses that answer; others fail like an empty bus (`ENXIO`).
        pub present: Vec<u8>,
    }

    impl Chip {
        pub fn aura(addr: u8, mode: u8, colour: [u8; 3]) -> Chip {
            let c = Chip { present: vec![addr], ..Default::default() };
            {
                let mut r = c.regs.lock().unwrap();
                for (reg, v) in [(0x20, 0x15), (0x21, 0x89), (0x07, mode), (0x04, colour[0]), (0x05, colour[1]), (0x06, colour[2])] {
                    r.insert((addr, reg), v);
                }
            }
            c
        }
    }

    impl Smbus for Chip {
        fn read_byte(&mut self, addr: u8, reg: u8) -> io::Result<u8> {
            if !self.present.contains(&addr) {
                return Err(io::Error::from_raw_os_error(6));
            }
            Ok(*self.regs.lock().unwrap().get(&(addr, reg)).unwrap_or(&0))
        }
        fn write_byte(&mut self, addr: u8, reg: u8, value: u8) -> io::Result<()> {
            if !self.present.contains(&addr) {
                return Err(io::Error::from_raw_os_error(6));
            }
            self.writes.lock().unwrap().push((addr, reg, value));
            self.regs.lock().unwrap().insert((addr, reg), value);
            Ok(())
        }
        fn write_word(&mut self, _: u8, _: u8, _: u16) -> io::Result<()> {
            unreachable!("an Aura GPU chip is spoken to in bytes")
        }
        fn write_block(&mut self, _: u8, _: u8, _: &[u8]) -> io::Result<()> {
            unreachable!("an Aura GPU chip is spoken to in bytes")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::Chip;
    use super::*;

    #[test]
    fn only_a_chip_with_the_magic_value_is_an_aura_controller() {
        let mut chip = Chip::aura(0x2A, 4, [1, 2, 3]);
        assert!(probe(&mut chip, 0x2A).unwrap());
        assert!(probe(&mut chip, 0x29).is_err(), "an empty address is an error, which the scan treats as no");
        chip.regs.lock().unwrap().insert((0x2A, 0x21), 0x00);
        assert!(!probe(&mut chip, 0x2A).unwrap(), "something else lives there");
        assert!(chip.writes.lock().unwrap().is_empty(), "probing writes nothing");
    }

    #[test]
    fn colours_are_written_directly_and_the_original_state_comes_back_without_ever_saving() {
        let mut chip = Chip::aura(0x2A, 4, [10, 20, 30]); // spectrum cycle, last colour 10 20 30
        let before = read_state(&mut chip, 0x2A).unwrap();
        assert_eq!(before, State { mode: 4, colour: [10, 20, 30] });
        take_control(&mut chip, 0x2A).unwrap();
        write_colour(&mut chip, 0x2A, [255, 0, 0]).unwrap();
        assert_eq!(read_state(&mut chip, 0x2A).unwrap(), State { mode: 1, colour: [255, 0, 0] });
        restore(&mut chip, 0x2A, before).unwrap();
        assert_eq!(read_state(&mut chip, 0x2A).unwrap(), before);
        assert!(chip.writes.lock().unwrap().iter().all(|w| w.1 != 0x0E), "the apply/save register is never written");
    }
}

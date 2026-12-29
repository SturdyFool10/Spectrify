//! SMBus "byte data" access: what every I2C lighting chip here is spoken to with. A trait so the drivers can be tested against a register
//! file, and a Linux implementation over `/dev/i2c-N`.

use std::io;

pub trait Smbus: Send {
    fn read_byte(&mut self, addr: u8, reg: u8) -> io::Result<u8>;
    fn write_byte(&mut self, addr: u8, reg: u8, value: u8) -> io::Result<()>;
    /// An SMBus "word data" write (low byte first on the wire).
    fn write_word(&mut self, addr: u8, reg: u8, value: u16) -> io::Result<()>;
    /// An SMBus "block data" write of up to 32 bytes.
    fn write_block(&mut self, addr: u8, reg: u8, data: &[u8]) -> io::Result<()>;
}

#[cfg(target_os = "linux")]
pub use linux::I2cDev;

#[cfg(target_os = "linux")]
mod linux {
    use super::Smbus;
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::os::fd::AsRawFd;

    const I2C_SLAVE: libc::c_ulong = 0x0703;
    const I2C_SMBUS: libc::c_ulong = 0x0720;
    const I2C_SMBUS_READ: u8 = 1;
    const I2C_SMBUS_WRITE: u8 = 0;
    const I2C_SMBUS_BYTE_DATA: u32 = 2;
    const I2C_SMBUS_WORD_DATA: u32 = 3;
    const I2C_SMBUS_BLOCK_DATA: u32 = 5;

    #[repr(C)]
    union SmbusData {
        byte: u8,
        word: u16,
        block: [u8; 34],
    }

    #[repr(C)]
    struct SmbusIoctl {
        read_write: u8,
        command: u8,
        size: u32,
        data: *mut SmbusData,
    }

    /// An open `/dev/i2c-N`. The target address is selected with `I2C_SLAVE` (not the force variant), so an address a kernel driver already
    /// owns is refused instead of shared.
    pub struct I2cDev {
        file: File,
        addr: Option<u8>,
    }

    impl I2cDev {
        pub fn open(path: &str) -> io::Result<I2cDev> {
            Ok(I2cDev { file: OpenOptions::new().read(true).write(true).open(path)?, addr: None })
        }

        fn select(&mut self, addr: u8) -> io::Result<()> {
            if self.addr != Some(addr) {
                // SAFETY: a plain integer argument to a documented i2c-dev ioctl on an fd we own
                if unsafe { libc::ioctl(self.file.as_raw_fd(), I2C_SLAVE, addr as libc::c_ulong) } < 0 {
                    return Err(io::Error::last_os_error());
                }
                self.addr = Some(addr);
            }
            Ok(())
        }

        fn transfer(&mut self, read_write: u8, reg: u8, size: u32, data: &mut SmbusData) -> io::Result<()> {
            let mut args = SmbusIoctl { read_write, command: reg, size, data };
            // SAFETY: `args` and `data` live for the call and match the kernel's `i2c_smbus_ioctl_data` layout
            if unsafe { libc::ioctl(self.file.as_raw_fd(), I2C_SMBUS, &mut args as *mut SmbusIoctl) } < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }
    }

    impl Smbus for I2cDev {
        fn read_byte(&mut self, addr: u8, reg: u8) -> io::Result<u8> {
            self.select(addr)?;
            let mut d = SmbusData { block: [0; 34] };
            self.transfer(I2C_SMBUS_READ, reg, I2C_SMBUS_BYTE_DATA, &mut d)?;
            // SAFETY: the kernel filled the `byte` member for a byte-data read
            Ok(unsafe { d.byte })
        }

        fn write_byte(&mut self, addr: u8, reg: u8, value: u8) -> io::Result<()> {
            self.select(addr)?;
            let mut d = SmbusData { byte: value };
            self.transfer(I2C_SMBUS_WRITE, reg, I2C_SMBUS_BYTE_DATA, &mut d)
        }

        fn write_word(&mut self, addr: u8, reg: u8, value: u16) -> io::Result<()> {
            self.select(addr)?;
            let mut d = SmbusData { word: value };
            self.transfer(I2C_SMBUS_WRITE, reg, I2C_SMBUS_WORD_DATA, &mut d)
        }

        fn write_block(&mut self, addr: u8, reg: u8, data: &[u8]) -> io::Result<()> {
            if data.len() > 32 {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "an SMBus block is at most 32 bytes"));
            }
            self.select(addr)?;
            let mut block = [0u8; 34];
            block[0] = data.len() as u8;
            block[1..1 + data.len()].copy_from_slice(data);
            let mut d = SmbusData { block };
            self.transfer(I2C_SMBUS_WRITE, reg, I2C_SMBUS_BLOCK_DATA, &mut d)
        }
    }
}

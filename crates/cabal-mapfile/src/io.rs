//! Little-endian cursor reader / vec writer shared by all formats.
use std::fmt;

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    Eof { at: usize, need: usize },
    BadVersion(u32),
    Invalid(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "io: {e}"),
            Error::Eof { at, need } => write!(f, "unexpected EOF at {at:#x} (need {need} bytes)"),
            Error::BadVersion(v) => write!(f, "unsupported .map version {v}"),
            Error::Invalid(s) => write!(f, "invalid data: {s}"),
        }
    }
}
impl std::error::Error for Error {}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}
pub type Result<T> = std::result::Result<T, Error>;

pub struct Reader<'a> {
    pub buf: &'a [u8],
    pub pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(buf: &'a [u8]) -> Self {
        Reader { buf, pos: 0 }
    }
    pub fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }
    pub fn bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        if self.remaining() < n {
            return Err(Error::Eof { at: self.pos, need: n });
        }
        let s = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }
    pub fn u8(&mut self) -> Result<u8> {
        Ok(self.bytes(1)?[0])
    }
    pub fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.bytes(2)?.try_into().unwrap()))
    }
    pub fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.bytes(4)?.try_into().unwrap()))
    }
    pub fn i32(&mut self) -> Result<i32> {
        Ok(self.u32()? as i32)
    }
    pub fn f32(&mut self) -> Result<f32> {
        Ok(f32::from_bits(self.u32()?))
    }
    pub fn f32s<const N: usize>(&mut self) -> Result<[f32; N]> {
        let mut a = [0f32; N];
        for v in a.iter_mut() {
            *v = self.f32()?;
        }
        Ok(a)
    }
    pub fn i32s<const N: usize>(&mut self) -> Result<[i32; N]> {
        let mut a = [0i32; N];
        for v in a.iter_mut() {
            *v = self.i32()?;
        }
        Ok(a)
    }
    /// Original editor string: u16 length + raw bytes (CP949, no NUL).
    pub fn string(&mut self) -> Result<Vec<u8>> {
        let n = self.u16()? as usize;
        Ok(self.bytes(n)?.to_vec())
    }
    pub fn vec_u8(&mut self, n: usize) -> Result<Vec<u8>> {
        Ok(self.bytes(n)?.to_vec())
    }
    pub fn vec_u32(&mut self, n: usize) -> Result<Vec<u32>> {
        let b = self.bytes(n * 4)?;
        Ok(b.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect())
    }
    pub fn vec_f32(&mut self, n: usize) -> Result<Vec<f32>> {
        let b = self.bytes(n * 4)?;
        Ok(b.chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect())
    }
}

pub struct Writer {
    pub buf: Vec<u8>,
}

impl Writer {
    pub fn with_capacity(n: usize) -> Self {
        Writer { buf: Vec::with_capacity(n) }
    }
    pub fn bytes(&mut self, b: &[u8]) {
        self.buf.extend_from_slice(b);
    }
    pub fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }
    pub fn u16(&mut self, v: u16) {
        self.bytes(&v.to_le_bytes());
    }
    pub fn u32(&mut self, v: u32) {
        self.bytes(&v.to_le_bytes());
    }
    pub fn i32(&mut self, v: i32) {
        self.u32(v as u32);
    }
    pub fn f32(&mut self, v: f32) {
        self.u32(v.to_bits());
    }
    pub fn f32s(&mut self, v: &[f32]) {
        for x in v {
            self.f32(*x);
        }
    }
    pub fn i32s(&mut self, v: &[i32]) {
        for x in v {
            self.i32(*x);
        }
    }
    pub fn string(&mut self, s: &[u8]) {
        self.u16(s.len() as u16);
        self.bytes(s);
    }
    pub fn vec_u32(&mut self, v: &[u32]) {
        self.buf.reserve(v.len() * 4);
        for x in v {
            self.u32(*x);
        }
    }
    pub fn vec_f32(&mut self, v: &[f32]) {
        self.buf.reserve(v.len() * 4);
        for x in v {
            self.f32(*x);
        }
    }
}

impl From<cabal_map::Error> for Error {
    fn from(e: cabal_map::Error) -> Self {
        Error::Invalid(e.0)
    }
}

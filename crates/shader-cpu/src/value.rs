use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Sc {
    F(f32),
    I(i32),
    U(u32),
    B(bool),
}

impl Sc {
    pub fn f(self) -> f32 {
        match self {
            Sc::F(v) => v,
            Sc::I(v) => v as f32,
            Sc::U(v) => v as f32,
            Sc::B(v) => v as u8 as f32,
        }
    }
    pub fn i(self) -> i32 {
        match self {
            Sc::F(v) => v as i32,
            Sc::I(v) => v,
            Sc::U(v) => v as i32,
            Sc::B(v) => v as i32,
        }
    }
    pub fn u(self) -> u32 {
        match self {
            Sc::F(v) => v as u32,
            Sc::I(v) => v as u32,
            Sc::U(v) => v,
            Sc::B(v) => v as u32,
        }
    }
    pub fn b(self) -> bool {
        match self {
            Sc::B(v) => v,
            Sc::F(v) => v != 0.0,
            Sc::I(v) => v != 0,
            Sc::U(v) => v != 0,
        }
    }
    pub fn bits(self) -> u32 {
        match self {
            Sc::F(v) => v.to_bits(),
            Sc::I(v) => v as u32,
            Sc::U(v) => v,
            Sc::B(v) => v as u32,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Root {
    Local { frame: u32, var: u32 },
    /// A storage buffer; `elem` is `None` for the buffer itself, `Some(i)` for element `i`.
    Buf { global: u32, elem: Option<u32> },
}

/// A reference to a variable, or to a part of one (field, array element, vector component).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ptr {
    pub root: Root,
    pub path: [u16; 4],
    pub len: u8,
}

impl Ptr {
    pub fn push(mut self, i: u32) -> Option<Ptr> {
        if let Root::Buf { elem: elem @ None, .. } = &mut self.root {
            *elem = Some(i);
            return Some(self);
        }
        if self.len as usize >= self.path.len() {
            return None;
        }
        self.path[self.len as usize] = i as u16;
        self.len += 1;
        Some(self)
    }
}

#[derive(Clone, Debug)]
pub enum Val {
    S(Sc),
    /// 2..=4 components.
    V(u8, [Sc; 4]),
    /// A struct or an array.
    Agg(Rc<Vec<Val>>),
    Ptr(Ptr),
}

impl Val {
    pub fn f(&self) -> f32 {
        self.scalar().f()
    }
    pub fn u(&self) -> u32 {
        self.scalar().u()
    }
    pub fn b(&self) -> bool {
        self.scalar().b()
    }
    pub fn scalar(&self) -> Sc {
        match self {
            Val::S(s) => *s,
            Val::V(_, c) => c[0],
            _ => Sc::U(0),
        }
    }
    pub fn vec(n: usize, c: [Sc; 4]) -> Val {
        Val::V(n as u8, c)
    }
}

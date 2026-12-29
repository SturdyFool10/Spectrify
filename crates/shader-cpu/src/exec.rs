use crate::error::Error;
use crate::value::{Ptr, Root, Sc, Val};
use naga::{
    Arena, ArraySize, BinaryOperator as Bo, Block, Expression as E, Function, Handle, Literal, MathFunction as Mf, Module, ScalarKind, Statement as St,
    StorageAccess, SwizzleComponent, TypeInner, UnaryOperator as Uo, VectorSize,
};
use std::collections::HashMap;
use std::rc::Rc;

type R<T> = Result<T, Error>;
const NONE: usize = usize::MAX;
const STEP_LIMIT: u64 = 20_000_000;

fn rt<T>(msg: impl Into<String>) -> R<T> {
    Err(Error::Runtime(msg.into()))
}

#[derive(Clone, Debug)]
pub struct Binding {
    pub group: u32,
    pub binding: u32,
    pub name: String,
    pub writable: bool,
    /// Floats per element: 1 for `array<f32>`, 4 for `array<vec4<f32>>`, ...
    pub components: usize,
    global: u32,
}

/// The buffers a dispatch reads and writes, as flat `f32` arrays keyed by `(group, binding)`.
#[derive(Default, Debug)]
pub struct Memory {
    bufs: HashMap<(u32, u32), Vec<f32>>,
}

impl Memory {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn set(&mut self, group: u32, binding: u32, data: Vec<f32>) {
        self.bufs.insert((group, binding), data);
    }
    pub fn get(&self, group: u32, binding: u32) -> Option<&[f32]> {
        self.bufs.get(&(group, binding)).map(Vec::as_slice)
    }
    pub fn take(&mut self, group: u32, binding: u32) -> Option<Vec<f32>> {
        self.bufs.remove(&(group, binding))
    }
}

pub struct Shader {
    module: Module,
    entry: usize,
    workgroup: [u32; 3],
    bindings: Vec<Binding>,
}

impl Shader {
    pub fn from_wgsl(source: &str, entry: &str) -> R<Shader> {
        let module = naga::front::wgsl::parse_str(source).map_err(|e| Error::Parse(e.emit_to_string(source)))?;
        let ei = module.entry_points.iter().position(|e| e.name == entry).ok_or_else(|| Error::NoEntry(entry.into()))?;
        let workgroup = module.entry_points[ei].workgroup_size;

        for (_, ty) in module.types.iter() {
            match &ty.inner {
                TypeInner::Matrix { .. } => return Err(Error::Unsupported("matrix types".into())),
                TypeInner::Image { .. } | TypeInner::Sampler { .. } => return Err(Error::Unsupported("textures and samplers".into())),
                TypeInner::Atomic(_) => return Err(Error::Unsupported("atomics".into())),
                TypeInner::Scalar(s) | TypeInner::Vector { scalar: s, .. } if s.width != 4 && !(s.kind == ScalarKind::Bool && s.width == 1) => return Err(Error::Unsupported(format!("{}-byte scalars", s.width))),
                _ => {}
            }
        }
        let funcs = module.functions.iter().map(|(_, f)| f).chain(std::iter::once(&module.entry_points[ei].function));
        for f in funcs {
            check_function(f)?;
        }

        let mut bindings = Vec::new();
        for (h, g) in module.global_variables.iter() {
            let Some(rb) = &g.binding else { continue };
            let (writable, ok) = match g.space {
                naga::AddressSpace::Storage { access } => (access.contains(StorageAccess::STORE), true),
                naga::AddressSpace::Uniform => (false, true),
                _ => (false, false),
            };
            if !ok {
                continue;
            }
            let components = match &module.types[g.ty].inner {
                TypeInner::Array { base, .. } => match &module.types[*base].inner {
                    TypeInner::Scalar(s) if s.kind == ScalarKind::Float => 1,
                    TypeInner::Vector { size, scalar } if scalar.kind == ScalarKind::Float => *size as usize,
                    other => return Err(Error::Unsupported(format!("buffer element type {other:?}; use array<f32> or array<vecN<f32>>"))),
                },
                other => return Err(Error::Unsupported(format!("resource of type {other:?}; use storage buffers of f32/vecN<f32>"))),
            };
            bindings.push(Binding { group: rb.group, binding: rb.binding, name: g.name.clone().unwrap_or_default(), writable, components, global: h.index() as u32 });
        }
        Ok(Shader { module, entry: ei, workgroup, bindings })
    }

    pub fn bindings(&self) -> &[Binding] {
        &self.bindings
    }

    pub fn workgroup_size(&self) -> [u32; 3] {
        self.workgroup
    }

    /// Runs the entry point for `global_invocation_id.x` in `0..invocations`, on up to `threads` threads.
    pub fn run(&self, mem: &mut Memory, invocations: u32, threads: usize) -> R<()> {
        for b in &self.bindings {
            let data = mem.bufs.get(&(b.group, b.binding)).ok_or(Error::MissingBuffer(b.group, b.binding))?;
            if data.len() % b.components != 0 {
                return Err(Error::BadBuffer { group: b.group, binding: b.binding, got: data.len(), stride: b.components });
            }
        }
        let threads = threads.clamp(1, 64).min(invocations.max(1) as usize);
        if threads == 1 {
            let mut writable: Vec<((u32, u32), Vec<f32>)> = Vec::new();
            for b in self.bindings.iter().filter(|b| b.writable) {
                writable.push(((b.group, b.binding), mem.bufs.remove(&(b.group, b.binding)).unwrap()));
            }
            let result = self.run_range(&mem.bufs, &mut writable, 0..invocations);
            for (k, v) in writable {
                mem.bufs.insert(k, v);
            }
            return result;
        }
        let chunk = invocations.div_ceil(threads as u32);
        let results: Vec<R<(u32, u32, Vec<((u32, u32), Vec<f32>)>)>> = std::thread::scope(|s| {
            let handles: Vec<_> = (0..threads as u32)
                .map(|t| {
                    let (a, b) = (t * chunk, ((t + 1) * chunk).min(invocations));
                    let bufs = &mem.bufs;
                    s.spawn(move || {
                        let mut writable: Vec<((u32, u32), Vec<f32>)> = self.bindings.iter().filter(|x| x.writable).map(|x| ((x.group, x.binding), bufs[&(x.group, x.binding)].clone())).collect();
                        self.run_range(bufs, &mut writable, a..b).map(|_| (a, b, writable))
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap_or_else(|_| rt("shader thread panicked"))).collect()
        });
        for r in results {
            let (a, b, writable) = r?;
            for (key, data) in writable {
                let comps = self.bindings.iter().find(|x| (x.group, x.binding) == key).unwrap().components;
                let dst = mem.bufs.get_mut(&key).unwrap();
                let (lo, hi) = ((a as usize * comps).min(dst.len()), (b as usize * comps).min(dst.len()));
                dst[lo..hi].copy_from_slice(&data[lo..hi]);
            }
        }
        Ok(())
    }

    fn run_range(&self, ro: &HashMap<(u32, u32), Vec<f32>>, writable: &mut [((u32, u32), Vec<f32>)], range: std::ops::Range<u32>) -> R<()> {
        let mut bufs: Vec<Option<Buf>> = (0..self.module.global_variables.len()).map(|_| None).collect();
        for b in &self.bindings {
            let comps = b.components;
            let data = if b.writable {
                // move the vector into the interpreter for the duration of the run
                let slot = writable.iter_mut().find(|(k, _)| *k == (b.group, b.binding)).unwrap();
                Data::Rw(std::mem::take(&mut slot.1))
            } else {
                Data::Ro(&ro[&(b.group, b.binding)])
            };
            bufs[b.global as usize] = Some(Buf { data, comps });
        }
        let mut run = Run { m: &self.module, bufs, frames: Vec::new(), steps: 0, consts: HashMap::new() };
        let ep = &self.module.entry_points[self.entry];
        let mut outcome = Ok(());
        for gid in range {
            run.steps = 0;
            if let Err(e) = run.invoke(&ep.function, gid, self.workgroup) {
                outcome = Err(e);
                break;
            }
        }
        for b in &self.bindings {
            if b.writable {
                if let Some(Buf { data: Data::Rw(v), .. }) = run.bufs[b.global as usize].take() {
                    writable.iter_mut().find(|(k, _)| *k == (b.group, b.binding)).unwrap().1 = v;
                }
            }
        }
        outcome
    }
}

fn check_function(f: &Function) -> R<()> {
    for (_, e) in f.expressions.iter() {
        let bad = match e {
            E::ImageSample { .. } | E::ImageLoad { .. } | E::ImageQuery { .. } => Some("texture sampling"),
            E::Derivative { .. } => Some("derivatives"),
            E::AtomicResult { .. } => Some("atomics"),
            E::WorkGroupUniformLoadResult { .. } => Some("workgroup memory"),
            E::Override(_) => Some("pipeline overrides"),
            E::Math { fun, .. } if !math_supported(*fun) => Some("this math function"),
            _ => None,
        };
        if let Some(what) = bad {
            return Err(Error::Unsupported(format!("{what} ({e:?})").chars().take(160).collect()));
        }
    }
    check_block(&f.body)
}

fn check_block(b: &Block) -> R<()> {
    for s in b.iter() {
        match s {
            St::Atomic { .. } | St::ImageStore { .. } | St::Kill | St::RayQuery { .. } | St::WorkGroupUniformLoad { .. } | St::SubgroupBallot { .. } | St::SubgroupGather { .. } | St::SubgroupCollectiveOperation { .. } => {
                return Err(Error::Unsupported("atomics, image stores, subgroup operations or discard".into()))
            }
            St::Block(b) => check_block(b)?,
            St::If { accept, reject, .. } => {
                check_block(accept)?;
                check_block(reject)?;
            }
            St::Switch { cases, .. } => {
                for c in cases {
                    check_block(&c.body)?;
                }
            }
            St::Loop { body, continuing, .. } => {
                check_block(body)?;
                check_block(continuing)?;
            }
            _ => {}
        }
    }
    Ok(())
}

fn math_supported(f: Mf) -> bool {
    use Mf::*;
    matches!(
        f,
        Abs | Min | Max | Clamp | Saturate | Cos | Cosh | Sin | Sinh | Tan | Tanh | Acos | Asin | Atan | Atan2 | Asinh | Acosh | Atanh | Radians | Degrees | Ceil | Floor | Round | Fract | Trunc
            | Exp | Exp2 | Log | Log2 | Pow | Dot | Cross | Distance | Length | Normalize | Reflect | Sign | Fma | Mix | Step | SmoothStep | Sqrt | InverseSqrt
    )
}

enum Data<'a> {
    Ro(&'a [f32]),
    Rw(Vec<f32>),
}

struct Buf<'a> {
    data: Data<'a>,
    comps: usize,
}

impl Buf<'_> {
    fn slice(&self) -> &[f32] {
        match &self.data {
            Data::Ro(s) => s,
            Data::Rw(v) => v,
        }
    }
}

struct Frame {
    locals: Vec<Val>,
    cache: Vec<Option<Val>>,
    args: Vec<Val>,
}

enum Flow {
    Next,
    Break,
    Continue,
    Return(Option<Val>),
}

struct Run<'a> {
    m: &'a Module,
    bufs: Vec<Option<Buf<'a>>>,
    frames: Vec<Frame>,
    steps: u64,
    consts: HashMap<u32, Val>,
}

fn sc_of(kind: ScalarKind, v: Sc) -> Sc {
    match kind {
        ScalarKind::Float | ScalarKind::AbstractFloat => Sc::F(v.f()),
        ScalarKind::Sint | ScalarKind::AbstractInt => Sc::I(v.i()),
        ScalarKind::Uint => Sc::U(v.u()),
        ScalarKind::Bool => Sc::B(v.b()),
    }
}

/// Components of a scalar or vector value.
fn comps(v: &Val) -> (usize, [Sc; 4]) {
    match v {
        Val::S(s) => (1, [*s; 4]),
        Val::V(n, c) => (*n as usize, *c),
        _ => (1, [Sc::U(0); 4]),
    }
}

fn from_comps(n: usize, c: [Sc; 4]) -> Val {
    if n == 1 { Val::S(c[0]) } else { Val::V(n as u8, c) }
}

/// Applies `f` per component, broadcasting scalars against vectors.
fn lanes2(a: &Val, b: &Val, f: impl Fn(Sc, Sc) -> Sc) -> Val {
    let ((na, ca), (nb, cb)) = (comps(a), comps(b));
    let n = na.max(nb);
    let mut out = [Sc::F(0.0); 4];
    for i in 0..n {
        out[i] = f(if na == 1 { ca[0] } else { ca[i] }, if nb == 1 { cb[0] } else { cb[i] });
    }
    from_comps(n, out)
}

fn lanes1(a: &Val, f: impl Fn(Sc) -> Sc) -> Val {
    let (n, c) = comps(a);
    let mut out = c;
    for i in 0..n {
        out[i] = f(c[i]);
    }
    from_comps(n, out)
}

fn lanes3(a: &Val, b: &Val, c: &Val, f: impl Fn(Sc, Sc, Sc) -> Sc) -> Val {
    let ((na, ca), (nb, cb), (nc, cc)) = (comps(a), comps(b), comps(c));
    let n = na.max(nb).max(nc);
    let mut out = [Sc::F(0.0); 4];
    for i in 0..n {
        let pick = |n: usize, c: &[Sc; 4]| if n == 1 { c[0] } else { c[i] };
        out[i] = f(pick(na, &ca), pick(nb, &cb), pick(nc, &cc));
    }
    from_comps(n, out)
}

fn is_float(a: Sc, b: Sc) -> bool {
    matches!(a, Sc::F(_)) || matches!(b, Sc::F(_))
}

fn binop(op: Bo, a: Sc, b: Sc) -> Sc {
    if is_float(a, b) {
        let (x, y) = (a.f(), b.f());
        return match op {
            Bo::Add => Sc::F(x + y),
            Bo::Subtract => Sc::F(x - y),
            Bo::Multiply => Sc::F(x * y),
            Bo::Divide => Sc::F(x / y),
            Bo::Modulo => Sc::F(x % y),
            Bo::Equal => Sc::B(x == y),
            Bo::NotEqual => Sc::B(x != y),
            Bo::Less => Sc::B(x < y),
            Bo::LessEqual => Sc::B(x <= y),
            Bo::Greater => Sc::B(x > y),
            Bo::GreaterEqual => Sc::B(x >= y),
            _ => Sc::F(f32::NAN),
        };
    }
    if let (Sc::B(x), Sc::B(y)) = (a, b) {
        return Sc::B(match op {
            Bo::And | Bo::LogicalAnd => x && y,
            Bo::InclusiveOr | Bo::LogicalOr => x || y,
            Bo::ExclusiveOr | Bo::NotEqual => x != y,
            Bo::Equal => x == y,
            _ => false,
        });
    }
    if matches!(a, Sc::U(_)) || matches!(b, Sc::U(_)) {
        let (x, y) = (a.u(), b.u());
        return match op {
            Bo::Add => Sc::U(x.wrapping_add(y)),
            Bo::Subtract => Sc::U(x.wrapping_sub(y)),
            Bo::Multiply => Sc::U(x.wrapping_mul(y)),
            Bo::Divide => Sc::U(x.checked_div(y).unwrap_or(0)),
            Bo::Modulo => Sc::U(x.checked_rem(y).unwrap_or(0)),
            Bo::Equal => Sc::B(x == y),
            Bo::NotEqual => Sc::B(x != y),
            Bo::Less => Sc::B(x < y),
            Bo::LessEqual => Sc::B(x <= y),
            Bo::Greater => Sc::B(x > y),
            Bo::GreaterEqual => Sc::B(x >= y),
            Bo::And => Sc::U(x & y),
            Bo::InclusiveOr => Sc::U(x | y),
            Bo::ExclusiveOr => Sc::U(x ^ y),
            Bo::ShiftLeft => Sc::U(x.wrapping_shl(y)),
            Bo::ShiftRight => Sc::U(x.wrapping_shr(y)),
            _ => Sc::U(0),
        };
    }
    let (x, y) = (a.i(), b.i());
    match op {
        Bo::Add => Sc::I(x.wrapping_add(y)),
        Bo::Subtract => Sc::I(x.wrapping_sub(y)),
        Bo::Multiply => Sc::I(x.wrapping_mul(y)),
        Bo::Divide => Sc::I(x.checked_div(y).unwrap_or(0)),
        Bo::Modulo => Sc::I(x.checked_rem(y).unwrap_or(0)),
        Bo::Equal => Sc::B(x == y),
        Bo::NotEqual => Sc::B(x != y),
        Bo::Less => Sc::B(x < y),
        Bo::LessEqual => Sc::B(x <= y),
        Bo::Greater => Sc::B(x > y),
        Bo::GreaterEqual => Sc::B(x >= y),
        Bo::And => Sc::I(x & y),
        Bo::InclusiveOr => Sc::I(x | y),
        Bo::ExclusiveOr => Sc::I(x ^ y),
        Bo::ShiftLeft => Sc::I(x.wrapping_shl(y as u32)),
        Bo::ShiftRight => Sc::I(x.wrapping_shr(y as u32)),
        _ => Sc::I(0),
    }
}

fn set_path(slot: &mut Val, path: &[u16], v: Val) {
    let Some((&i, rest)) = path.split_first() else {
        *slot = v;
        return;
    };
    match slot {
        Val::Agg(a) => {
            if let Some(el) = Rc::make_mut(a).get_mut(i as usize) {
                set_path(el, rest, v);
            }
        }
        Val::V(_, c) => c[i as usize] = v.scalar(),
        _ => {}
    }
}

fn get_path(mut v: &Val, path: &[u16]) -> Val {
    for &i in path {
        match v {
            Val::Agg(a) => match a.get(i as usize) {
                Some(x) => v = x,
                None => return Val::S(Sc::U(0)),
            },
            Val::V(_, c) => return Val::S(c[i as usize]),
            _ => return Val::S(Sc::U(0)),
        }
    }
    v.clone()
}

impl<'a> Run<'a> {
    fn invoke(&mut self, f: &'a Function, gid: u32, wg: [u32; 3]) -> R<()> {
        self.frames.clear();
        let mut args = Vec::new();
        for a in &f.arguments {
            let u3 = |x: u32, y: u32, z: u32| Val::vec(3, [Sc::U(x), Sc::U(y), Sc::U(z), Sc::U(0)]);
            args.push(match &a.binding {
                Some(naga::Binding::BuiltIn(naga::BuiltIn::GlobalInvocationId)) => u3(gid, 0, 0),
                Some(naga::Binding::BuiltIn(naga::BuiltIn::LocalInvocationId)) => u3(gid % wg[0].max(1), 0, 0),
                Some(naga::Binding::BuiltIn(naga::BuiltIn::WorkGroupId)) => u3(gid / wg[0].max(1), 0, 0),
                Some(naga::Binding::BuiltIn(naga::BuiltIn::LocalInvocationIndex)) => Val::S(Sc::U(gid % wg[0].max(1))),
                other => return Err(Error::Unsupported(format!("entry point argument {other:?}"))),
            });
        }
        self.call(f, args).map(|_| ())
    }

    fn call(&mut self, f: &'a Function, args: Vec<Val>) -> R<Option<Val>> {
        let fr = self.frames.len();
        self.frames.push(Frame { locals: Vec::new(), cache: vec![None; f.expressions.len()], args });
        for (_, l) in f.local_variables.iter() {
            let v = match l.init {
                Some(init) => self.eval(&f.expressions, fr, init)?,
                None => self.zero(l.ty)?,
            };
            self.frames[fr].locals.push(v);
        }
        let flow = self.exec(f, fr, &f.body);
        self.frames.pop();
        match flow? {
            Flow::Return(v) => Ok(v),
            _ => Ok(None),
        }
    }

    fn exec(&mut self, f: &'a Function, fr: usize, block: &'a Block) -> R<Flow> {
        for s in block.iter() {
            self.steps += 1;
            if self.steps > STEP_LIMIT {
                return rt("shader exceeded the step limit (infinite loop?)");
            }
            match s {
                St::Emit(range) => {
                    for h in range.clone() {
                        self.frames[fr].cache[h.index()] = None;
                        self.eval(&f.expressions, fr, h)?;
                    }
                }
                St::Block(b) => match self.exec(f, fr, b)? {
                    Flow::Next => {}
                    other => return Ok(other),
                },
                St::If { condition, accept, reject } => {
                    let c = self.eval(&f.expressions, fr, *condition)?.b();
                    match self.exec(f, fr, if c { accept } else { reject })? {
                        Flow::Next => {}
                        other => return Ok(other),
                    }
                }
                St::Switch { selector, cases } => {
                    let sel = self.eval(&f.expressions, fr, *selector)?.scalar();
                    let hit = cases
                        .iter()
                        .position(|c| match c.value {
                            naga::SwitchValue::I32(v) => v == sel.i(),
                            naga::SwitchValue::U32(v) => v == sel.u(),
                            naga::SwitchValue::Default => false,
                        })
                        .or_else(|| cases.iter().position(|c| matches!(c.value, naga::SwitchValue::Default)));
                    if let Some(mut i) = hit {
                        loop {
                            match self.exec(f, fr, &cases[i].body)? {
                                Flow::Next => {}
                                Flow::Break => break,
                                other => return Ok(other),
                            }
                            if cases[i].fall_through && i + 1 < cases.len() {
                                i += 1;
                            } else {
                                break;
                            }
                        }
                    }
                }
                St::Loop { body, continuing, break_if } => loop {
                    self.steps += 1;
                    if self.steps > STEP_LIMIT {
                        return rt("shader exceeded the step limit (infinite loop?)");
                    }
                    match self.exec(f, fr, body)? {
                        Flow::Break => break,
                        Flow::Return(v) => return Ok(Flow::Return(v)),
                        Flow::Next | Flow::Continue => {}
                    }
                    if let Flow::Return(v) = self.exec(f, fr, continuing)? {
                        return Ok(Flow::Return(v));
                    }
                    if let Some(b) = break_if {
                        if self.eval(&f.expressions, fr, *b)?.b() {
                            break;
                        }
                    }
                },
                St::Break => return Ok(Flow::Break),
                St::Continue => return Ok(Flow::Continue),
                St::Return { value } => {
                    let v = match value {
                        Some(h) => Some(self.eval(&f.expressions, fr, *h)?),
                        None => None,
                    };
                    return Ok(Flow::Return(v));
                }
                St::Store { pointer, value } => {
                    let p = self.eval(&f.expressions, fr, *pointer)?;
                    let v = self.eval(&f.expressions, fr, *value)?;
                    self.store(&p, v)?;
                }
                St::Call { function, arguments, result } => {
                    let mut args = Vec::with_capacity(arguments.len());
                    for a in arguments {
                        args.push(self.eval(&f.expressions, fr, *a)?);
                    }
                    let callee = &self.m.functions[*function];
                    let ret = self.call(callee, args)?;
                    if let Some(r) = result {
                        self.frames[fr].cache[r.index()] = ret;
                    }
                }
                St::ControlBarrier(_) | St::MemoryBarrier(_) => {}
                other => return Err(Error::Unsupported(format!("statement {other:?}").chars().take(100).collect())),
            }
        }
        Ok(Flow::Next)
    }

    fn lit(l: &Literal) -> R<Val> {
        Ok(Val::S(match *l {
            Literal::F32(v) => Sc::F(v),
            Literal::F64(v) => Sc::F(v as f32),
            Literal::AbstractFloat(v) => Sc::F(v as f32),
            Literal::I32(v) => Sc::I(v),
            Literal::AbstractInt(v) => Sc::I(v as i32),
            Literal::U32(v) => Sc::U(v),
            Literal::Bool(v) => Sc::B(v),
            other => return Err(Error::Unsupported(format!("literal {other:?}"))),
        }))
    }

    fn zero(&self, ty: Handle<naga::Type>) -> R<Val> {
        Ok(match &self.m.types[ty].inner {
            TypeInner::Scalar(s) => Val::S(sc_of(s.kind, Sc::U(0))),
            TypeInner::Vector { size, scalar } => Val::vec(*size as usize, [sc_of(scalar.kind, Sc::U(0)); 4]),
            TypeInner::Struct { members, .. } => Val::Agg(Rc::new(members.iter().map(|m| self.zero(m.ty)).collect::<R<Vec<_>>>()?)),
            TypeInner::Array { base, size: ArraySize::Constant(n), .. } => {
                let z = self.zero(*base)?;
                Val::Agg(Rc::new(vec![z; n.get() as usize]))
            }
            other => return Err(Error::Unsupported(format!("zero value of {other:?}"))),
        })
    }

    fn eval(&mut self, arena: &'a Arena<E>, fr: usize, h: Handle<E>) -> R<Val> {
        if fr != NONE {
            if let Some(v) = &self.frames[fr].cache[h.index()] {
                return Ok(v.clone());
            }
        }
        let v = match &arena[h] {
            E::Literal(l) => return Self::lit(l),
            E::Constant(c) => {
                if let Some(v) = self.consts.get(&(c.index() as u32)) {
                    return Ok(v.clone());
                }
                let m = self.m;
                let v = self.eval(&m.global_expressions, NONE, m.constants[*c].init)?;
                self.consts.insert(c.index() as u32, v.clone());
                return Ok(v);
            }
            E::ZeroValue(t) => self.zero(*t)?,
            E::Compose { ty, components } => {
                let mut vals = Vec::with_capacity(components.len());
                for c in components {
                    vals.push(self.eval(arena, fr, *c)?);
                }
                match &self.m.types[*ty].inner {
                    TypeInner::Vector { size, scalar } => {
                        let mut out = [Sc::F(0.0); 4];
                        let mut k = 0;
                        for v in &vals {
                            let (n, c) = comps(v);
                            for x in c.iter().take(n) {
                                if k < 4 {
                                    out[k] = sc_of(scalar.kind, *x);
                                    k += 1;
                                }
                            }
                        }
                        Val::vec(*size as usize, out)
                    }
                    TypeInner::Struct { .. } | TypeInner::Array { .. } => Val::Agg(Rc::new(vals)),
                    other => return Err(Error::Unsupported(format!("compose of {other:?}"))),
                }
            }
            E::Access { base, index } => {
                let b = self.eval(arena, fr, *base)?;
                let i = self.eval(arena, fr, *index)?.u();
                self.access(b, i)?
            }
            E::AccessIndex { base, index } => {
                let b = self.eval(arena, fr, *base)?;
                self.access(b, *index)?
            }
            E::Splat { size, value } => {
                let s = self.eval(arena, fr, *value)?.scalar();
                Val::vec(*size as usize, [s; 4])
            }
            E::Swizzle { size, vector, pattern } => {
                let (_, c) = comps(&self.eval(arena, fr, *vector)?);
                let mut out = [Sc::F(0.0); 4];
                for (i, p) in pattern.iter().take(*size as usize).enumerate() {
                    out[i] = c[match p {
                        SwizzleComponent::X => 0,
                        SwizzleComponent::Y => 1,
                        SwizzleComponent::Z => 2,
                        SwizzleComponent::W => 3,
                    }];
                }
                Val::vec(*size as usize, out)
            }
            E::FunctionArgument(i) => self.frames[fr].args.get(*i as usize).cloned().ok_or_else(|| Error::Runtime("bad argument index".into()))?,
            E::GlobalVariable(g) => Val::Ptr(Ptr { root: Root::Buf { global: g.index() as u32, elem: None }, path: [0; 4], len: 0 }),
            E::LocalVariable(l) => Val::Ptr(Ptr { root: Root::Local { frame: fr as u32, var: l.index() as u32 }, path: [0; 4], len: 0 }),
            E::Load { pointer } => {
                let p = self.eval(arena, fr, *pointer)?;
                self.load(&p)?
            }
            E::Unary { op, expr } => {
                let v = self.eval(arena, fr, *expr)?;
                lanes1(&v, |s| match (op, s) {
                    (Uo::Negate, Sc::F(x)) => Sc::F(-x),
                    (Uo::Negate, Sc::I(x)) => Sc::I(x.wrapping_neg()),
                    (Uo::Negate, Sc::U(x)) => Sc::U(x.wrapping_neg()),
                    (Uo::LogicalNot, x) => Sc::B(!x.b()),
                    (Uo::BitwiseNot, Sc::I(x)) => Sc::I(!x),
                    (Uo::BitwiseNot, Sc::U(x)) => Sc::U(!x),
                    (Uo::BitwiseNot, Sc::B(x)) => Sc::B(!x),
                    (_, x) => x,
                })
            }
            E::Binary { op, left, right } => {
                let (a, b) = (self.eval(arena, fr, *left)?, self.eval(arena, fr, *right)?);
                lanes2(&a, &b, |x, y| binop(*op, x, y))
            }
            E::Select { condition, accept, reject } => {
                let (c, a, r) = (self.eval(arena, fr, *condition)?, self.eval(arena, fr, *accept)?, self.eval(arena, fr, *reject)?);
                match c {
                    Val::S(s) => if s.b() { a } else { r },
                    _ => lanes3(&c, &a, &r, |c, a, r| if c.b() { a } else { r }),
                }
            }
            E::Relational { fun, argument } => {
                let v = self.eval(arena, fr, *argument)?;
                let (n, c) = comps(&v);
                match fun {
                    naga::RelationalFunction::All => Val::S(Sc::B(c.iter().take(n).all(|x| x.b()))),
                    naga::RelationalFunction::Any => Val::S(Sc::B(c.iter().take(n).any(|x| x.b()))),
                    naga::RelationalFunction::IsNan => lanes1(&v, |x| Sc::B(x.f().is_nan())),
                    naga::RelationalFunction::IsInf => lanes1(&v, |x| Sc::B(x.f().is_infinite())),
                }
            }
            E::Math { fun, arg, arg1, arg2, .. } => {
                let a = self.eval(arena, fr, *arg)?;
                let b = match arg1 {
                    Some(h) => Some(self.eval(arena, fr, *h)?),
                    None => None,
                };
                let c = match arg2 {
                    Some(h) => Some(self.eval(arena, fr, *h)?),
                    None => None,
                };
                math(*fun, a, b, c)?
            }
            E::As { expr, target } => {
                let v = self.eval(arena, fr, *expr)?;
                lanes1(&v, |s| sc_of(target.kind, s))
            }
            E::Bitcast { expr, ty } => {
                let v = self.eval(arena, fr, *expr)?;
                let kind = match &self.m.types[*ty].inner {
                    TypeInner::Scalar(s) | TypeInner::Vector { scalar: s, .. } => s.kind,
                    other => return Err(Error::Unsupported(format!("bitcast to {other:?}"))),
                };
                lanes1(&v, |s| {
                    let b = s.bits();
                    match kind {
                        ScalarKind::Float => Sc::F(f32::from_bits(b)),
                        ScalarKind::Sint => Sc::I(b as i32),
                        _ => Sc::U(b),
                    }
                })
            }
            E::ArrayLength(h) => {
                let p = self.eval(arena, fr, *h)?;
                match p {
                    Val::Ptr(Ptr { root: Root::Buf { global, .. }, .. }) => {
                        let b = self.bufs[global as usize].as_ref().ok_or_else(|| Error::Runtime("unbound buffer".into()))?;
                        Val::S(Sc::U((b.slice().len() / b.comps) as u32))
                    }
                    _ => return rt("arrayLength of a non-buffer"),
                }
            }
            E::CallResult(_) => return rt("call result read before the call ran"),
            other => return Err(Error::Unsupported(format!("expression {other:?}").chars().take(100).collect())),
        };
        if fr != NONE {
            self.frames[fr].cache[h.index()] = Some(v.clone());
        }
        Ok(v)
    }

    fn access(&self, base: Val, i: u32) -> R<Val> {
        Ok(match base {
            Val::Ptr(p) => Val::Ptr(p.push(i).ok_or_else(|| Error::Runtime("access path too deep".into()))?),
            Val::V(n, c) => Val::S(*c.get(i as usize).filter(|_| (i as usize) < n as usize).ok_or_else(|| Error::Runtime("vector index out of range".into()))?),
            Val::Agg(a) => a.get(i as usize).cloned().ok_or_else(|| Error::Runtime(format!("index {i} out of range")))?,
            Val::S(_) => return rt("indexing a scalar"),
        })
    }

    fn buf(&self, global: u32) -> R<&Buf<'a>> {
        self.bufs.get(global as usize).and_then(Option::as_ref).ok_or_else(|| Error::Runtime("unbound buffer".into()))
    }

    fn load(&self, p: &Val) -> R<Val> {
        let Val::Ptr(p) = p else { return Ok(p.clone()) };
        let path = &p.path[..p.len as usize];
        match p.root {
            Root::Local { frame, var } => Ok(get_path(&self.frames[frame as usize].locals[var as usize], path)),
            Root::Buf { global, elem: Some(e) } => {
                let b = self.buf(global)?;
                let at = e as usize * b.comps;
                let s = b.slice().get(at..at + b.comps).ok_or_else(|| Error::Runtime(format!("buffer read out of range ({e} of {})", b.slice().len() / b.comps)))?;
                if let Some(&k) = path.first() {
                    return Ok(Val::S(Sc::F(s[k as usize])));
                }
                if b.comps == 1 {
                    Ok(Val::S(Sc::F(s[0])))
                } else {
                    let mut c = [Sc::F(0.0); 4];
                    for (i, x) in s.iter().enumerate() {
                        c[i] = Sc::F(*x);
                    }
                    Ok(Val::vec(b.comps, c))
                }
            }
            Root::Buf { elem: None, .. } => rt("loading a whole buffer"),
        }
    }

    fn store(&mut self, p: &Val, v: Val) -> R<()> {
        let Val::Ptr(p) = p else { return rt("store through a non-pointer") };
        let path = &p.path[..p.len as usize];
        match p.root {
            Root::Local { frame, var } => {
                set_path(&mut self.frames[frame as usize].locals[var as usize], path, v);
                Ok(())
            }
            Root::Buf { global, elem: Some(e) } => {
                let b = self.bufs.get_mut(global as usize).and_then(Option::as_mut).ok_or_else(|| Error::Runtime("unbound buffer".into()))?;
                let comps = b.comps;
                let Data::Rw(data) = &mut b.data else { return rt("write to a read-only buffer") };
                let at = e as usize * comps;
                if at + comps > data.len() {
                    return rt(format!("buffer write out of range (element {e})"));
                }
                if let Some(&k) = path.first() {
                    data[at + k as usize] = v.f();
                } else {
                    let (n, c) = comps_of(&v);
                    for i in 0..comps.min(n) {
                        data[at + i] = c[i].f();
                    }
                }
                Ok(())
            }
            Root::Buf { elem: None, .. } => rt("storing a whole buffer"),
        }
    }
}

fn comps_of(v: &Val) -> (usize, [Sc; 4]) {
    comps(v)
}

fn math(fun: Mf, a: Val, b: Option<Val>, c: Option<Val>) -> R<Val> {
    use Mf::*;
    let need = |o: Option<Val>| o.ok_or_else(|| Error::Runtime("missing math argument".into()));
    let f1 = |a: &Val, f: fn(f32) -> f32| lanes1(a, |x| Sc::F(f(x.f())));
    Ok(match fun {
        Abs => lanes1(&a, |x| match x {
            Sc::F(v) => Sc::F(v.abs()),
            Sc::I(v) => Sc::I(v.wrapping_abs()),
            o => o,
        }),
        Min | Max => {
            let b = need(b)?;
            lanes2(&a, &b, |x, y| match (x, y) {
                (Sc::I(p), Sc::I(q)) => Sc::I(if fun == Min { p.min(q) } else { p.max(q) }),
                (Sc::U(p), Sc::U(q)) => Sc::U(if fun == Min { p.min(q) } else { p.max(q) }),
                _ => Sc::F(if fun == Min { x.f().min(y.f()) } else { x.f().max(y.f()) }),
            })
        }
        Clamp => {
            let (lo, hi) = (need(b)?, need(c)?);
            lanes3(&a, &lo, &hi, |x, l, h| match (x, l, h) {
                (Sc::I(x), Sc::I(l), Sc::I(h)) => Sc::I(x.max(l).min(h)),
                (Sc::U(x), Sc::U(l), Sc::U(h)) => Sc::U(x.max(l).min(h)),
                _ => Sc::F(x.f().max(l.f()).min(h.f())),
            })
        }
        Saturate => f1(&a, |x| x.clamp(0.0, 1.0)),
        Cos => f1(&a, f32::cos),
        Cosh => f1(&a, f32::cosh),
        Sin => f1(&a, f32::sin),
        Sinh => f1(&a, f32::sinh),
        Tan => f1(&a, f32::tan),
        Tanh => f1(&a, f32::tanh),
        Acos => f1(&a, f32::acos),
        Asin => f1(&a, f32::asin),
        Atan => f1(&a, f32::atan),
        Asinh => f1(&a, f32::asinh),
        Acosh => f1(&a, f32::acosh),
        Atanh => f1(&a, f32::atanh),
        Radians => f1(&a, f32::to_radians),
        Degrees => f1(&a, f32::to_degrees),
        Ceil => f1(&a, f32::ceil),
        Floor => f1(&a, f32::floor),
        Round => f1(&a, f32::round_ties_even),
        Fract => f1(&a, |x| x - x.floor()),
        Trunc => f1(&a, f32::trunc),
        Exp => f1(&a, f32::exp),
        Exp2 => f1(&a, f32::exp2),
        Log => f1(&a, f32::ln),
        Log2 => f1(&a, f32::log2),
        Sqrt => f1(&a, f32::sqrt),
        InverseSqrt => f1(&a, |x| 1.0 / x.sqrt()),
        Sign => lanes1(&a, |x| match x {
            Sc::F(v) => Sc::F(if v > 0.0 { 1.0 } else if v < 0.0 { -1.0 } else { 0.0 }),
            Sc::I(v) => Sc::I(v.signum()),
            o => o,
        }),
        Pow => lanes2(&a, &need(b)?, |x, y| Sc::F(x.f().powf(y.f()))),
        Atan2 => lanes2(&a, &need(b)?, |y, x| Sc::F(y.f().atan2(x.f()))),
        Step => lanes2(&a, &need(b)?, |e, x| Sc::F(if x.f() < e.f() { 0.0 } else { 1.0 })),
        Mix => lanes3(&a, &need(b)?, &need(c)?, |x, y, t| Sc::F(x.f() + (y.f() - x.f()) * t.f())),
        SmoothStep => lanes3(&a, &need(b)?, &need(c)?, |e0, e1, x| {
            let t = ((x.f() - e0.f()) / (e1.f() - e0.f())).clamp(0.0, 1.0);
            Sc::F(t * t * (3.0 - 2.0 * t))
        }),
        Fma => lanes3(&a, &need(b)?, &need(c)?, |x, y, z| Sc::F(x.f().mul_add(y.f(), z.f()))),
        Dot => {
            let b = need(b)?;
            let ((n, ca), (_, cb)) = (comps(&a), comps(&b));
            Val::S(Sc::F((0..n).map(|i| ca[i].f() * cb[i].f()).sum()))
        }
        Length => {
            let (n, ca) = comps(&a);
            Val::S(Sc::F((0..n).map(|i| ca[i].f() * ca[i].f()).sum::<f32>().sqrt()))
        }
        Distance => {
            let b = need(b)?;
            let ((n, ca), (_, cb)) = (comps(&a), comps(&b));
            Val::S(Sc::F((0..n).map(|i| (ca[i].f() - cb[i].f()).powi(2)).sum::<f32>().sqrt()))
        }
        Normalize => {
            let (n, ca) = comps(&a);
            let len = (0..n).map(|i| ca[i].f() * ca[i].f()).sum::<f32>().sqrt();
            lanes1(&a, |x| Sc::F(x.f() / len))
        }
        Cross => {
            let b = need(b)?;
            let ((_, p), (_, q)) = (comps(&a), comps(&b));
            let (p, q) = ([p[0].f(), p[1].f(), p[2].f()], [q[0].f(), q[1].f(), q[2].f()]);
            Val::vec(3, [Sc::F(p[1] * q[2] - p[2] * q[1]), Sc::F(p[2] * q[0] - p[0] * q[2]), Sc::F(p[0] * q[1] - p[1] * q[0]), Sc::F(0.0)])
        }
        Reflect => {
            let b = need(b)?;
            let d = math(Dot, b.clone(), Some(a.clone()), None)?.f();
            lanes2(&a, &b, |i, n| Sc::F(i.f() - 2.0 * d * n.f()))
        }
        other => return Err(Error::Unsupported(format!("math function {other:?}"))),
    })
}

#[allow(dead_code)]
fn _size_check(_: VectorSize) {}

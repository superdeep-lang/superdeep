//! Little-endian relocatable objects. All cross-section references are symbolic.
//! Keep the platform writer separate from instruction selection for cross tests.
use std::collections::BTreeMap;

// The first Mach-O input determines ld's default deployment target. Use the
// Clang probe that also describes the embedded C helpers and the LLVM path.
fn macos_version(target: &str) -> Option<u32> {
    let triple = target
        .lines()
        .find_map(|s| s.strip_prefix("target triple = "))?;
    let (_, version) = triple.trim_matches('"').split_once("-apple-macosx")?;
    let mut parts = version.split('.');
    let major = parts.next()?.parse::<u16>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u8>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u8>().ok()?;
    parts
        .next()
        .is_none()
        .then_some((u32::from(major) << 16) | (u32::from(minor) << 8) | u32::from(patch))
}

fn mach_min_os() -> u32 {
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        macos_version(crate::TARGET).expect("missing macOS deployment target in Clang probe")
    } else {
        // Cross-emission fixture on non-Apple hosts.
        11 << 16
    }
}

#[test]
fn mach_deployment_version() {
    let parse =
        |version| macos_version(&format!(r#"target triple = "arm64-apple-macosx{version}""#));
    assert_eq!(parse("11.0.0"), Some(0x000b0000));
    assert_eq!(parse("14.5.1"), Some(0x000e0501));
    assert_eq!(parse("27.0"), Some(0x001b0000));
    assert_eq!(parse("14.256"), None);
    assert_eq!(parse("14.0.1.2"), None);
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Target {
    Elf,
    Mach,
}
#[derive(Clone, Copy, Debug)]
pub(super) enum Fix {
    Call,
    Literal,
    Page,
    Offset,
}
pub(super) struct Object {
    pub target: Target,
    pub out_of_range: bool,
    pub task: bool,
    pub code: Vec<u8>,
    pub data: Vec<u8>,
    defs: BTreeMap<String, (u8, u32)>,
    refs: Vec<(u32, Fix, String)>,
}
trait Bytes {
    fn d(&mut self, n: u32);
    fn q(&mut self, n: u64);
    fn h(&mut self, n: u16);
    fn pad(&mut self, n: usize);
    fn name(&mut self, s: &str);
    fn field(&mut self, s: &str) -> u32;
}
impl Bytes for Vec<u8> {
    fn d(&mut self, n: u32) {
        self.extend(n.to_le_bytes())
    }
    fn q(&mut self, n: u64) {
        self.extend(n.to_le_bytes())
    }
    fn h(&mut self, n: u16) {
        self.extend(n.to_le_bytes())
    }
    fn pad(&mut self, n: usize) {
        self.resize(self.len().next_multiple_of(n), 0)
    }
    fn name(&mut self, s: &str) {
        let off = self.len();
        self.extend(s.as_bytes());
        self.resize(off + 16, 0)
    }
    fn field(&mut self, s: &str) -> u32 {
        let i = self.len();
        self.extend(s.as_bytes());
        self.push(0);
        i as u32
    }
}

impl Object {
    pub fn new(target: Target) -> Self {
        Self {
            target,
            out_of_range: false,
            task: false,
            code: vec![],
            data: vec![],
            defs: BTreeMap::new(),
            refs: vec![],
        }
    }
    pub fn define(&mut self, name: String) {
        self.defs.insert(name, (1, self.code.len() as u32));
    }
    pub fn literal(&mut self, name: String, b: &[u8]) {
        self.data.pad(8);
        self.defs.insert(name, (2, self.data.len() as u32));
        self.data.q(b.len() as u64);
        self.data.extend(b);
    }
    pub fn reference(&mut self, kind: Fix, name: String) {
        self.defs.entry(name.clone()).or_default();
        self.refs.push((self.code.len() as u32, kind, name));
    }
    pub fn finish(mut self) -> Vec<u8> {
        self.code.pad(8);
        self.data.pad(8);
        match self.target {
            Target::Elf => self.elf(),
            Target::Mach => self.mach(),
        }
    }
    fn elf(&self) -> Vec<u8> {
        let mut out = vec![0; 64];
        out[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        out[16..24].copy_from_slice(&[1, 0, 62, 0, 1, 0, 0, 0]);
        out[52] = 64;
        out[58] = 64;
        out[60] = 7;
        out[62] = 5;
        let mut strings = vec![0];
        let mut sym = vec![0; 24];
        let mut indices = BTreeMap::new();
        for (name, (section, at)) in &self.defs {
            indices.insert(name, (sym.len() / 24) as u64);
            sym.d(strings.field(name));
            sym.push(match section {
                1 => 18,
                2 => 17,
                _ => 16,
            });
            sym.push(if *section == 0 { 0 } else { 2 });
            sym.h(*section as u16);
            sym.q(*at as u64);
            sym.q(0);
        }
        let mut rela = vec![];
        for (off, kind, name) in &self.refs {
            rela.q(*off as u64);
            rela.q((indices[name] << 32)
                | match kind {
                    Fix::Call => 4,
                    Fix::Literal => 2,
                    _ => unreachable!(),
                });
            rela.q((-4i64) as u64);
        }
        let mut headers = vec![0; 64];
        let mut section = |title, ty, flags, data: &[u8], link, info, align, size| {
            out.pad(align);
            headers.d(strings.field(title));
            headers.d(ty);
            headers.q(flags);
            headers.q(0);
            headers.q(out.len() as u64);
            headers.q(data.len() as u64);
            headers.d(link);
            headers.d(info);
            headers.q(align as u64);
            headers.q(size);
            out.extend(data);
        };
        section(".text", 1, 6, &self.code, 0, 0, 16, 0);
        section(".rodata", 1, 2, &self.data, 0, 0, 8, 0);
        section(".rela.text", 4, 0x40, &rela, 4, 1, 8, 24);
        section(".symtab", 2, 0, &sym, 5, 1, 8, 24);
        // Both section and symbol names use the same string table.
        let name = strings.field(".strtab");
        let stack = strings.field(".note.GNU-stack");
        for (title, ty, n) in [(name, 3, strings.len()), (stack, 1, 0)] {
            headers.d(title);
            headers.d(ty);
            headers.q(0);
            headers.q(0);
            headers.q(out.len() as u64);
            headers.q(n as u64);
            headers.q(0);
            headers.q(1);
            headers.q(0);
        }
        out.extend(strings);
        out.pad(8);
        let shoff = out.len() as u64;
        out[40..48].copy_from_slice(&shoff.to_le_bytes());
        out.extend(headers);
        out
    }
    fn mach(&self) -> Vec<u8> {
        // MH_OBJECT with LC_SEGMENT_64, LC_BUILD_VERSION, LC_SYMTAB and
        // LC_DYSYMTAB. External definitions precede undefined imports.
        const COMMANDS: u32 = 72 + 2 * 80 + 24 + 24 + 80;
        let base = 32 + COMMANDS;
        let t = self.code.len() as u32;
        let d = self.data.len() as u32;
        let mut out = vec![];
        let mut sym = vec![];
        let mut strings = vec![0];
        let mut indices = BTreeMap::new();
        let mut defined = 0;
        for undefined in [false, true] {
            for (name, &(section, at)) in &self.defs {
                if (section == 0) != undefined {
                    continue;
                }
                indices.insert(name, (sym.len() / 16) as u32);
                sym.d(strings.field(&format!("_{name}")));
                sym.push(if undefined {
                    1
                } else {
                    defined += 1;
                    0x0f
                });
                sym.push(section);
                sym.h(0);
                sym.q((at + if section == 2 { t } else { 0 }) as u64);
            }
        }
        strings.pad(8);
        let n = self.refs.len() as u32;
        let reloc = base + t + d;
        let symbols = reloc + 8 * n;
        let total = indices.len() as u32;
        for x in [
            0xfeedfacf, 0x0100000c, 0, 1, 4, COMMANDS, 0x2000, 0, 0x19, 232,
        ] {
            out.d(x)
        }
        out.name("");
        out.q(0);
        out.q((t + d) as u64);
        out.q(base as u64);
        out.q((t + d) as u64);
        for x in [7, 7, 2, 0] {
            out.d(x)
        }
        for (name, addr, size, flags, off, count) in [
            ("__text", 0, t, 0x80000400, reloc, n),
            ("__const", t, d, 0, 0, 0),
        ] {
            out.name(name);
            out.name("__TEXT");
            out.q(addr as u64);
            out.q(size as u64);
            for x in [base + addr, 3, off, count, flags, 0, 0, 0] {
                out.d(x)
            }
        }
        for x in [
            0x32,
            24,
            1,
            mach_min_os(),
            0,
            0,
            2,
            24,
            symbols,
            total,
            symbols + sym.len() as u32,
            strings.len() as u32,
            0xb,
            80,
            0,
            0,
            0,
            defined,
            defined,
            total - defined,
        ] {
            out.d(x)
        }
        out.extend([0; 48]);
        debug_assert_eq!(out.len(), base as usize);
        out.extend(&self.code);
        out.extend(&self.data);
        for (off, kind, name) in self.refs.iter().rev() {
            let ty = match kind {
                Fix::Call => 0x2d,
                Fix::Page => 0x3d,
                Fix::Offset => 0x4c,
                _ => unreachable!(),
            };
            out.d(*off);
            out.d((ty << 24) | indices[name]);
        }
        out.extend(sym);
        out.extend(strings);
        out
    }
}

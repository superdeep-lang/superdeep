//! Two-register instruction selector. Spill homes live above SP, including
//! across calls. No red zone or callee-save scratch. Stack arguments use a temporary aligned area.
use super::object::{Fix, Object, Target};

pub(super) struct Branch(usize, bool);
impl Object {
    fn x(&mut self, b: &[u8]) {
        self.code.extend(b)
    }
    fn word(&mut self, n: u32) {
        self.x(&n.to_le_bytes())
    }
    fn ins(&mut self, b: &[u8], a: u32) {
        if self.target == Target::Elf {
            self.x(b)
        } else {
            self.word(a)
        }
    }
    pub fn begin(&mut self, name: String, slots: usize) -> Result<(), String> {
        self.task = false;
        if slots
            > if self.target == Target::Elf {
                4096
            } else {
                510
            }
        {
            return Err(format!("large frame in {name}"));
        }
        self.define(name);
        let bytes = (slots as u32 * 8).next_multiple_of(16);
        if self.target == Target::Elf {
            self.x(&[0x55, 0x48, 0x89, 0xe5]);
            // Touch each page so a large spill frame cannot skip the stack guard.
            let mut left = bytes;
            while left >= 4096 {
                self.x(&[0x48, 0x81, 0xec]);
                self.word(4096);
                self.x(&[0x84, 0x04, 0x24]);
                left -= 4096;
            }
            self.x(&[0x48, 0x81, 0xec]);
            self.word(left)
        } else {
            self.word(0xa9bf7bfd);
            self.word(0x910003fd);
            self.word(0xd10003ff | bytes << 10)
        }
        Ok(())
    }
    // On Linux, r12 is callee-saved and addresses stable reactor slots.
    // Each resume saves the caller's r12 and realigns rsp for ordinary calls.
    pub fn begin_task(&mut self, name: String, slots: usize) -> Result<(), String> {
        if self.target != Target::Elf || slots > 4096 {
            return Err(format!("async frame for {name}"));
        }
        self.define(name);
        self.task = true;
        self.x(&[0x41, 0x54, 0x49, 0x89, 0xfc, 0x48, 0x8b, 0x47, 0xf8]);
        self.x(&[0x48, 0x85, 0xc0, 0x74, 0x02, 0xff, 0xe0]);
        Ok(())
    }
    pub fn suspend(&mut self) {
        assert!(self.task);
        // Save the address immediately after this yield at slots[-1].
        self.x(&[
            0x48, 0x8d, 0x05, 8, 0, 0, 0, 0x49, 0x89, 0x44, 0x24, 0xf8, 0x41, 0x5c, 0xc3,
        ]);
    }
    pub fn ret(&mut self) {
        if self.task {
            self.x(&[0x48, 0x89, 0xc7]);
            self.call("sd_finish");
            self.x(&[0x41, 0x5c, 0xc3]);
            return;
        }
        if self.target == Target::Elf {
            self.x(&[0xc9, 0xc3])
        } else {
            self.word(0x910003bf);
            self.word(0xa8c17bfd);
            self.word(0xd65f03c0)
        }
    }
    pub fn number(&mut self, n: i64) {
        if self.target == Target::Elf {
            self.x(&[0x48, 0xb8]);
            self.x(&n.to_le_bytes())
        } else {
            for i in 0..4 {
                let part = ((n >> (16 * i)) as u32) & 65535;
                if i == 0 || part != 0 {
                    self.word(
                        (if i == 0 { 0xd2800000 } else { 0xf2800000 }) | (i << 21) | (part << 5),
                    )
                }
            }
        }
    }
    pub fn add_small(&mut self, n: u32) {
        if self.target == Target::Elf {
            self.x(&[0x48, 0x05]);
            self.word(n)
        } else {
            self.word(0x91000000 | (n << 10))
        }
    }
    fn stack(&mut self, slot: usize, r: u8, op: u8, a: u32) {
        if self.target == Target::Elf {
            let mode = if slot < 16 { 0x44 } else { 0x84 };
            self.x(&[
                0x48 | ((r >> 3) << 2) | u8::from(self.task),
                op,
                mode | ((r & 7) << 3),
                0x24,
            ]);
            if slot < 16 {
                self.code.push((slot * 8) as u8)
            } else {
                self.word(slot as u32 * 8)
            }
        } else {
            self.word(a | ((slot as u32) << 10) | r as u32)
        }
    }
    fn reg(&self, i: usize) -> u8 {
        if self.target == Target::Elf {
            [7, 6, 2, 1, 8, 9][i]
        } else {
            i as u8
        }
    }
    fn register_count(&self) -> usize {
        if self.target == Target::Elf {
            6
        } else {
            8
        }
    }
    pub fn parameter(&mut self, i: usize) {
        let regs = self.register_count();
        if i < regs {
            self.stack(i, self.reg(i), 0x89, 0xf90003e0)
        } else {
            // The frame pointer addresses the saved FP and return address.
            let word = 2 + (i - regs) as u32;
            if self.target == Target::Elf {
                self.x(&[0x48, 0x8b, 0x85]);
                self.word(word * 8);
            } else {
                self.word(0xf94003a0 | (word << 10));
            }
            self.save(i);
        }
    }
    pub fn call_slots(&mut self, name: &str, slots: &[usize]) {
        let regs = self.register_count();
        let words = slots.len().saturating_sub(regs).next_multiple_of(2);
        let shift = if self.task { 0 } else { words };
        if words > 0 {
            let bytes = (words * 8) as u32;
            if self.target == Target::Elf {
                self.x(&[0x48, 0x81, 0xec]);
                self.word(bytes);
            } else {
                self.word(0xd10003ff | (bytes << 10));
            }
            // Store extras before loading register arguments, including x0.
            for (i, s) in slots[regs..].iter().enumerate() {
                self.load(*s + shift);
                let task = self.task;
                self.task = false;
                self.save(i);
                self.task = task;
            }
        }
        for (i, s) in slots.iter().take(regs).enumerate() {
            self.arg(i, *s + shift);
        }
        self.call(name);
        if words > 0 {
            let bytes = (words * 8) as u32;
            if self.target == Target::Elf {
                self.x(&[0x48, 0x81, 0xc4]);
                self.word(bytes);
            } else {
                self.word(0x910003ff | (bytes << 10));
            }
        }
    }
    pub fn arg(&mut self, i: usize, s: usize) {
        self.stack(s, self.reg(i), 0x8b, 0xf94003e0)
    }
    pub fn save(&mut self, s: usize) {
        self.stack(s, 0, 0x89, 0xf90003e0)
    }
    pub fn load(&mut self, s: usize) {
        self.stack(s, 0, 0x8b, 0xf94003e0)
    }
    pub fn other(&mut self, s: usize) {
        self.stack(s, 1, 0x8b, 0xf94003e0)
    }
    pub fn address(&mut self, s: usize) {
        if self.target == Target::Elf {
            self.stack(s, 0, 0x8d, 0)
        } else {
            self.word(0x910003e0 | ((s as u32 * 8) << 10))
        }
    }
    pub fn deref(&mut self) {
        self.ins(&[0x48, 0x8b, 0], 0xf9400000)
    }
    pub fn store(&mut self) {
        self.ins(&[0x48, 0x89, 1], 0xf9000020)
    }
    pub fn call(&mut self, name: &str) {
        if self.target == Target::Elf {
            self.x(&[0xe8])
        }
        self.reference(Fix::Call, name.into());
        self.word(if self.target == Target::Elf {
            0
        } else {
            0x94000000
        })
    }
    pub fn string(&mut self, name: String, b: &[u8]) {
        self.literal(name.clone(), b);
        self.symbol_address(name);
    }
    pub fn symbol_address(&mut self, name: String) {
        if self.target == Target::Elf {
            self.x(&[0x48, 0x8d, 5]);
            self.reference(Fix::Literal, name);
            self.word(0)
        } else {
            self.reference(Fix::Page, name.clone());
            self.word(0x90000000);
            self.reference(Fix::Offset, name);
            self.word(0x91000000)
        }
    }
    pub fn jump(&mut self, truth: Option<bool>) -> Branch {
        if self.target == Target::Elf {
            if let Some(t) = truth {
                self.x(&[0x48, 0x85, 0xc0, 0x0f, 0x84 + t as u8])
            } else {
                self.x(&[0xe9])
            }
            self.word(0)
        } else {
            self.word(match truth {
                None => 0x14000000,
                Some(false) => 0xb4000000,
                Some(true) => 0xb5000000,
            })
        }
        Branch(self.code.len() - 4, truth.is_some())
    }
    pub fn patch(&mut self, Branch(at, cond): Branch, to: usize) {
        let mut d = to as i64 - at as i64;
        if self.target == Target::Elf {
            d -= 4
        } else {
            let inst = u32::from_le_bytes(self.code[at..at + 4].try_into().unwrap());
            if d.unsigned_abs() >= 1 << 20 {
                self.out_of_range = true;
                return;
            }
            d = (inst
                | if cond {
                    ((d as u32 >> 2) & 0x7ffff) << 5
                } else {
                    (d as u32 >> 2) & 0x3ffffff
                }) as i64;
        }
        self.code[at..at + 4].copy_from_slice(&(d as u32).to_le_bytes())
    }
    pub fn here(&mut self, b: Branch) {
        self.patch(b, self.code.len())
    }
    pub fn op(&mut self, op: &str) -> Result<(), String> {
        match op {
            "+" => self.ins(&[0x48, 1, 0xc8], 0x8b010000),
            "-" => self.ins(&[0x48, 0x29, 0xc8], 0xcb010000),
            "*" => self.ins(&[0x48, 0x0f, 0xaf, 0xc1], 0x9b017c00),
            "&" => self.ins(&[0x48, 0x21, 0xc8], 0x8a010000),
            "|" => self.ins(&[0x48, 0x09, 0xc8], 0xaa010000),
            "^" => self.ins(&[0x48, 0x31, 0xc8], 0xca010000),
            _ => {
                let (x, c) = match op {
                    "==" => (4, 0),
                    "!=" => (5, 1),
                    "<" => (12, 11),
                    ">=" => (13, 10),
                    ">" => (15, 12),
                    "<=" => (14, 13),
                    _ => return Err(format!("operator {op}")),
                };
                self.ins(&[0x48, 0x39, 0xc8], 0xeb01001f);
                self.ins(
                    &[15, 0x90 + x, 0xc0, 0x48, 0x0f, 0xb6, 0xc0],
                    0x9a9f07e0 | ((c ^ 1) << 12),
                )
            }
        }
        Ok(())
    }
}

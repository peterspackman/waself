//! A minimal WebAssembly emitter.

pub const I32: u8 = 0x7f;
pub const I64: u8 = 0x7e;
pub const F32: u8 = 0x7d;
pub const F64: u8 = 0x7c;
pub const V128: u8 = 0x7b;

pub fn uleb(b: &mut Vec<u8>, mut v: u64) {
    loop {
        let x = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            b.push(x);
            return;
        }
        b.push(x | 0x80);
    }
}

pub fn sleb(b: &mut Vec<u8>, mut v: i64) {
    loop {
        let x = (v & 0x7f) as u8;
        v >>= 7;
        if (v == 0 && x & 0x40 == 0) || (v == -1 && x & 0x40 != 0) {
            b.push(x);
            return;
        }
        b.push(x | 0x80);
    }
}

#[allow(dead_code)]
pub mod op {
    pub const UNREACHABLE: u8 = 0x00;
    pub const BLOCK: u8 = 0x02;
    pub const LOOP: u8 = 0x03;
    pub const IF: u8 = 0x04;
    pub const ELSE: u8 = 0x05;
    pub const END: u8 = 0x0b;
    pub const BR: u8 = 0x0c;
    pub const BR_IF: u8 = 0x0d;
    pub const BR_TABLE: u8 = 0x0e;
    pub const RETURN: u8 = 0x0f;
    pub const CALL: u8 = 0x10;
    pub const CALL_INDIRECT: u8 = 0x11;
    pub const RETURN_CALL: u8 = 0x12;
    pub const RETURN_CALL_INDIRECT: u8 = 0x13;
    pub const DROP: u8 = 0x1a;
    pub const SELECT: u8 = 0x1b;

    pub const I32_CONST: u8 = 0x41;
    pub const I32_LOAD: u8 = 0x28;
    pub const I64_LOAD: u8 = 0x29;
    pub const F32_LOAD: u8 = 0x2a;
    pub const F64_LOAD: u8 = 0x2b;
    pub const I32_LOAD8_S: u8 = 0x2c;
    pub const I32_LOAD8_U: u8 = 0x2d;
    pub const I32_LOAD16_S: u8 = 0x2e;
    pub const I32_LOAD16_U: u8 = 0x2f;
    pub const I64_LOAD8_S: u8 = 0x30;
    pub const I64_LOAD8_U: u8 = 0x31;
    pub const I64_LOAD16_S: u8 = 0x32;
    pub const I64_LOAD16_U: u8 = 0x33;
    pub const I64_LOAD32_S: u8 = 0x34;
    pub const I64_LOAD32_U: u8 = 0x35;
    pub const I32_STORE: u8 = 0x36;
    pub const I64_STORE: u8 = 0x37;
    pub const F32_STORE: u8 = 0x38;
    pub const F64_STORE: u8 = 0x39;
    pub const I32_STORE8: u8 = 0x3a;
    pub const I32_STORE16: u8 = 0x3b;
    pub const I64_STORE8: u8 = 0x3c;
    pub const I64_STORE16: u8 = 0x3d;
    pub const I64_STORE32: u8 = 0x3e;

    pub const I32_EQZ: u8 = 0x45;
    pub const I32_EQ: u8 = 0x46;
    pub const I32_NE: u8 = 0x47;
    pub const I32_LT_S: u8 = 0x48;
    pub const I32_LT_U: u8 = 0x49;
    pub const I32_GT_S: u8 = 0x4a;
    pub const I32_GT_U: u8 = 0x4b;
    pub const I32_LE_S: u8 = 0x4c;
    pub const I32_LE_U: u8 = 0x4d;
    pub const I32_GE_S: u8 = 0x4e;
    pub const I32_GE_U: u8 = 0x4f;
    pub const I64_EQZ: u8 = 0x50;
    pub const I64_EQ: u8 = 0x51;
    pub const I64_NE: u8 = 0x52;
    pub const I64_LT_S: u8 = 0x53;
    pub const I64_LT_U: u8 = 0x54;
    pub const I64_GT_S: u8 = 0x55;
    pub const I64_GT_U: u8 = 0x56;
    pub const I64_LE_S: u8 = 0x57;
    pub const I64_LE_U: u8 = 0x58;
    pub const I64_GE_S: u8 = 0x59;
    pub const I64_GE_U: u8 = 0x5a;
    pub const F32_EQ: u8 = 0x5b;
    pub const F32_LT: u8 = 0x5d;
    pub const F32_GT: u8 = 0x5e;
    pub const F32_LE: u8 = 0x5f;
    pub const F32_GE: u8 = 0x60;
    pub const F64_EQ: u8 = 0x61;
    pub const F64_LT: u8 = 0x63;
    pub const F64_GT: u8 = 0x64;
    pub const F64_LE: u8 = 0x65;
    pub const F64_GE: u8 = 0x66;

    pub const I32_CLZ: u8 = 0x67;
    pub const I32_CTZ: u8 = 0x68;
    pub const I32_POPCNT: u8 = 0x69;
    pub const I32_ADD: u8 = 0x6a;
    pub const I32_SUB: u8 = 0x6b;
    pub const I32_MUL: u8 = 0x6c;
    pub const I32_DIV_S: u8 = 0x6d;
    pub const I32_DIV_U: u8 = 0x6e;
    pub const I32_REM_S: u8 = 0x6f;
    pub const I32_REM_U: u8 = 0x70;
    pub const I32_AND: u8 = 0x71;
    pub const I32_OR: u8 = 0x72;
    pub const I32_XOR: u8 = 0x73;
    pub const I32_SHL: u8 = 0x74;
    pub const I32_SHR_S: u8 = 0x75;
    pub const I32_SHR_U: u8 = 0x76;
    pub const I32_ROTL: u8 = 0x77;
    pub const I32_ROTR: u8 = 0x78;
    pub const I64_CLZ: u8 = 0x79;
    pub const I64_CTZ: u8 = 0x7a;
    pub const I64_POPCNT: u8 = 0x7b;
    pub const I64_ADD: u8 = 0x7c;
    pub const I64_SUB: u8 = 0x7d;
    pub const I64_MUL: u8 = 0x7e;
    pub const I64_DIV_S: u8 = 0x7f;
    pub const I64_DIV_U: u8 = 0x80;
    pub const I64_REM_S: u8 = 0x81;
    pub const I64_REM_U: u8 = 0x82;
    pub const I64_AND: u8 = 0x83;
    pub const I64_OR: u8 = 0x84;
    pub const I64_XOR: u8 = 0x85;
    pub const I64_SHL: u8 = 0x86;
    pub const I64_SHR_S: u8 = 0x87;
    pub const I64_SHR_U: u8 = 0x88;
    pub const I64_ROTL: u8 = 0x89;
    pub const I64_ROTR: u8 = 0x8a;

    pub const F32_ABS: u8 = 0x8b;
    pub const F32_NEAREST: u8 = 0x90;
    pub const F32_SQRT: u8 = 0x91;
    pub const F32_ADD: u8 = 0x92;
    pub const F32_SUB: u8 = 0x93;
    pub const F32_MUL: u8 = 0x94;
    pub const F32_DIV: u8 = 0x95;
    pub const F64_ABS: u8 = 0x99;
    pub const F64_NEG: u8 = 0x9a;
    pub const F64_NEAREST: u8 = 0x9e;
    pub const F64_SQRT: u8 = 0x9f;
    pub const F64_ADD: u8 = 0xa0;
    pub const F64_SUB: u8 = 0xa1;
    pub const F64_MUL: u8 = 0xa2;
    pub const F64_DIV: u8 = 0xa3;

    pub const I32_WRAP: u8 = 0xa7;
    pub const I64_EXTEND_I32_S: u8 = 0xac;
    pub const I64_EXTEND_I32_U: u8 = 0xad;
    pub const F32_CONVERT_I32_S: u8 = 0xb2;
    pub const F32_CONVERT_I64_S: u8 = 0xb4;
    pub const F32_DEMOTE: u8 = 0xb6;
    pub const F64_CONVERT_I32_S: u8 = 0xb7;
    pub const F64_CONVERT_I64_S: u8 = 0xb9;
    pub const F64_PROMOTE: u8 = 0xbb;
    pub const I32_REINTERPRET_F32: u8 = 0xbc;
    pub const I64_REINTERPRET_F64: u8 = 0xbd;
    pub const F32_REINTERPRET_I32: u8 = 0xbe;
    pub const F64_REINTERPRET_I64: u8 = 0xbf;
    pub const I32_EXTEND8_S: u8 = 0xc0;
    pub const I32_EXTEND16_S: u8 = 0xc1;
    pub const I64_EXTEND8_S: u8 = 0xc2;
    pub const I64_EXTEND16_S: u8 = 0xc3;
    pub const I64_EXTEND32_S: u8 = 0xc4;
}

#[allow(dead_code)]
pub mod v {
    pub const LOAD: u32 = 0;
    pub const LOAD8_SPLAT: u32 = 7;
    pub const LOAD16_SPLAT: u32 = 8;
    pub const LOAD32_SPLAT: u32 = 9;
    pub const LOAD64_SPLAT: u32 = 10;
    pub const STORE: u32 = 11;
    pub const CONST: u32 = 12;
    pub const SHUFFLE: u32 = 13;
    pub const SWIZZLE: u32 = 14;
    pub const I8_SPLAT: u32 = 15;
    pub const I16_SPLAT: u32 = 16;
    pub const I32_SPLAT: u32 = 17;
    pub const I64_SPLAT: u32 = 18;
    pub const F32_SPLAT: u32 = 19;
    pub const F64_SPLAT: u32 = 20;
    pub const I8_EXTRACT_U: u32 = 22;
    pub const I8_REPLACE: u32 = 23;
    pub const I16_EXTRACT_U: u32 = 25;
    pub const I16_REPLACE: u32 = 26;
    pub const I32_EXTRACT: u32 = 27;
    pub const I32_REPLACE: u32 = 28;
    pub const I64_EXTRACT: u32 = 29;
    pub const I64_REPLACE: u32 = 30;
    pub const F32_EXTRACT: u32 = 31;
    pub const F32_REPLACE: u32 = 32;
    pub const F64_EXTRACT: u32 = 33;
    pub const F64_REPLACE: u32 = 34;
    pub const I8_EQ: u32 = 35;
    pub const I8_GT_S: u32 = 39;
    pub const I16_EQ: u32 = 45;
    pub const I16_GT_S: u32 = 49;
    pub const I32_EQ: u32 = 55;
    pub const I32_GT_S: u32 = 59;
    pub const I32_LE_S: u32 = 61;
    pub const F32_EQ: u32 = 65;
    pub const F32_NE: u32 = 66;
    pub const F32_LT: u32 = 67;
    pub const F32_LE: u32 = 69;
    pub const F64_EQ: u32 = 71;
    pub const F64_NE: u32 = 72;
    pub const F64_LT: u32 = 73;
    pub const F64_LE: u32 = 75;
    pub const NOT: u32 = 77;
    pub const AND: u32 = 78;
    pub const ANDNOT: u32 = 79;
    pub const OR: u32 = 80;
    pub const XOR: u32 = 81;
    pub const BITSELECT: u32 = 82;
    pub const ANY_TRUE: u32 = 83;
    pub const LOAD8_LANE: u32 = 84;
    pub const LOAD16_LANE: u32 = 85;
    pub const LOAD32_LANE: u32 = 86;
    pub const LOAD64_LANE: u32 = 87;
    pub const STORE8_LANE: u32 = 88;
    pub const STORE16_LANE: u32 = 89;
    pub const STORE32_LANE: u32 = 90;
    pub const STORE64_LANE: u32 = 91;
    pub const LOAD32_ZERO: u32 = 92;
    pub const LOAD64_ZERO: u32 = 93;
    pub const F32_DEMOTE_ZERO: u32 = 94;
    pub const F64_PROMOTE_LOW: u32 = 95;
    pub const I8_ABS: u32 = 96;
    pub const I8_NEG: u32 = 97;
    pub const I8_BITMASK: u32 = 100;
    pub const I8_NARROW_I16_S: u32 = 101;
    pub const I8_NARROW_I16_U: u32 = 102;
    pub const F32_CEIL: u32 = 103;
    pub const F32_FLOOR: u32 = 104;
    pub const F32_TRUNC: u32 = 105;
    pub const F32_NEAREST: u32 = 106;
    pub const I8_SHL: u32 = 107;
    pub const I8_ADD: u32 = 110;
    pub const I8_ADD_SAT_S: u32 = 111;
    pub const I8_ADD_SAT_U: u32 = 112;
    pub const I8_SUB: u32 = 113;
    pub const I8_SUB_SAT_S: u32 = 114;
    pub const I8_SUB_SAT_U: u32 = 115;
    pub const F64_CEIL: u32 = 116;
    pub const F64_FLOOR: u32 = 117;
    pub const I8_MIN_S: u32 = 118;
    pub const I8_MIN_U: u32 = 119;
    pub const I8_MAX_S: u32 = 120;
    pub const I8_MAX_U: u32 = 121;
    pub const F64_TRUNC: u32 = 122;
    pub const I8_AVGR_U: u32 = 123;
    pub const I16_EXTADD_I8_U: u32 = 125;
    pub const I16_ABS: u32 = 128;
    pub const I16_NEG: u32 = 129;
    pub const I16_BITMASK: u32 = 132;
    pub const I16_NARROW_I32_S: u32 = 133;
    pub const I16_NARROW_I32_U: u32 = 134;
    pub const I16_EXTEND_LOW_S: u32 = 135;
    pub const I16_EXTEND_HIGH_S: u32 = 136;
    pub const I16_EXTEND_LOW_U: u32 = 137;
    pub const I16_EXTEND_HIGH_U: u32 = 138;
    pub const I16_SHL: u32 = 139;
    pub const I16_SHR_S: u32 = 140;
    pub const I16_SHR_U: u32 = 141;
    pub const I16_ADD: u32 = 142;
    pub const I16_ADD_SAT_S: u32 = 143;
    pub const I16_ADD_SAT_U: u32 = 144;
    pub const I16_SUB: u32 = 145;
    pub const I16_SUB_SAT_S: u32 = 146;
    pub const I16_SUB_SAT_U: u32 = 147;
    pub const F64_NEAREST: u32 = 148;
    pub const I16_MUL: u32 = 149;
    pub const I16_MIN_S: u32 = 150;
    pub const I16_MIN_U: u32 = 151;
    pub const I16_MAX_S: u32 = 152;
    pub const I16_MAX_U: u32 = 153;
    pub const I16_AVGR_U: u32 = 155;
    pub const I16_EXTMUL_LOW_S: u32 = 156;
    pub const I16_EXTMUL_HIGH_S: u32 = 157;
    pub const I32_EXTADD_I16_U: u32 = 127;
    pub const I32_ABS: u32 = 160;
    pub const I32_NEG: u32 = 161;
    pub const I32_BITMASK: u32 = 164;
    pub const I32_EXTEND_LOW_S: u32 = 167;
    pub const I32_EXTEND_HIGH_S: u32 = 168;
    pub const I32_EXTEND_LOW_U: u32 = 169;
    pub const I32_EXTEND_HIGH_U: u32 = 170;
    pub const I32_SHL: u32 = 171;
    pub const I32_SHR_S: u32 = 172;
    pub const I32_SHR_U: u32 = 173;
    pub const I32_ADD: u32 = 174;
    pub const I32_SUB: u32 = 177;
    pub const I32_MUL: u32 = 181;
    pub const I32_MIN_S: u32 = 182;
    pub const I32_MIN_U: u32 = 183;
    pub const I32_MAX_S: u32 = 184;
    pub const I32_MAX_U: u32 = 185;
    pub const I32_DOT: u32 = 186;
    pub const I32_EXTMUL_LOW_S: u32 = 188;
    pub const I32_EXTMUL_HIGH_S: u32 = 189;
    pub const I32_EXTMUL_LOW_U: u32 = 190;
    pub const I32_EXTMUL_HIGH_U: u32 = 191;
    pub const I64_BITMASK: u32 = 196;
    pub const I64_EXTEND_LOW_S: u32 = 199;
    pub const I64_EXTEND_HIGH_S: u32 = 200;
    pub const I64_EXTEND_LOW_U: u32 = 201;
    pub const I64_EXTEND_HIGH_U: u32 = 202;
    pub const I64_SHL: u32 = 203;
    pub const I64_SHR_U: u32 = 205;
    pub const I64_ADD: u32 = 206;
    pub const I64_SUB: u32 = 209;
    pub const I64_EQ: u32 = 214;
    pub const I64_GT_S: u32 = 217;
    pub const I64_EXTMUL_LOW_S: u32 = 220;
    pub const I64_EXTMUL_LOW_U: u32 = 222;
    pub const F32_ABS: u32 = 224;
    pub const F32_SQRT: u32 = 227;
    pub const F32_ADD: u32 = 228;
    pub const F32_SUB: u32 = 229;
    pub const F32_MUL: u32 = 230;
    pub const F32_DIV: u32 = 231;
    pub const F32_PMIN: u32 = 234;
    pub const F32_PMAX: u32 = 235;
    pub const F64_ABS: u32 = 236;
    pub const F64_NEG: u32 = 237;
    pub const F64_SQRT: u32 = 239;
    pub const F64_ADD: u32 = 240;
    pub const F64_SUB: u32 = 241;
    pub const F64_MUL: u32 = 242;
    pub const F64_DIV: u32 = 243;
    pub const F64_PMIN: u32 = 246;
    pub const F64_PMAX: u32 = 247;
    pub const I32_TRUNC_SAT_F32_S: u32 = 248;
    pub const F32_CONVERT_I32_S: u32 = 250;
    pub const I32_TRUNC_SAT_F64_S_ZERO: u32 = 252;
    pub const F64_CONVERT_LOW_I32_S: u32 = 254;
}

#[derive(Default, Clone)]
pub struct Code {
    pub b: Vec<u8>,
    /// Range of the last `local.set`.
    last: (usize, usize),
    /// Offsets of unlikely branches: see `hints`.
    pub cold: Vec<u32>,
}

impl Code {
    #[inline]
    pub fn op(&mut self, o: u8) -> &mut Self {
        self.b.push(o);
        self
    }
    pub fn u(&mut self, v: u32) -> &mut Self {
        uleb(&mut self.b, v as u64);
        self
    }
    pub fn i32c(&mut self, v: i32) -> &mut Self {
        self.b.push(0x41);
        sleb(&mut self.b, v as i64);
        self
    }
    pub fn i64c(&mut self, v: i64) -> &mut Self {
        self.b.push(0x42);
        sleb(&mut self.b, v);
        self
    }
    pub fn f64c(&mut self, v: f64) -> &mut Self {
        self.b.push(0x44);
        self.b.extend_from_slice(&v.to_bits().to_le_bytes());
        self
    }
    pub fn f32c(&mut self, v: f32) -> &mut Self {
        self.b.push(0x43);
        self.b.extend_from_slice(&v.to_bits().to_le_bytes());
        self
    }
    pub fn v128_zero(&mut self) -> &mut Self {
        self.vconst([0; 16])
    }
    pub fn vconst(&mut self, v: [u8; 16]) -> &mut Self {
        self.simd(v::CONST);
        self.b.extend_from_slice(&v);
        self
    }
    pub fn get(&mut self, l: u32) -> &mut Self {
        let (a, e) = self.last;
        if e > a && e == self.b.len() {
            // Just set: use `local.tee` instead.
            let v = self.b[a + 1..].iter().rev().fold(0, |v, &x| v << 7 | (x & 0x7f) as u32);
            if v == l {
                self.b[a] = 0x22;
                self.last = (0, 0);
                return self;
            }
        }
        self.b.push(0x20);
        self.u(l)
    }
    pub fn set(&mut self, l: u32) -> &mut Self {
        let a = self.b.len();
        self.b.push(0x21);
        self.u(l);
        self.last = (a, self.b.len());
        self
    }
    /// Takes the code so far.
    pub fn take(&mut self) -> Vec<u8> {
        self.last = (0, 0);
        self.cold.clear();
        std::mem::take(&mut self.b)
    }
    /// Marks the start of code that may be cut out again.
    pub fn cut(&mut self) -> usize {
        self.last = (0, 0);
        self.b.len()
    }
    pub fn truncate(&mut self, n: usize) {
        self.last = (0, 0);
        self.b.truncate(n);
        self.cold.retain(|&c| (c as usize) < n);
    }
    pub fn tee(&mut self, l: u32) -> &mut Self {
        self.b.push(0x22);
        self.u(l)
    }
    pub fn mem(&mut self, o: u8, off: u32) -> &mut Self {
        self.b.push(o);
        self.b.push(0); // unaligned hint: always valid
        self.u(off)
    }
    pub fn simd(&mut self, o: u32) -> &mut Self {
        self.b.push(0xfd);
        self.u(o)
    }
    pub fn vmem(&mut self, o: u32, off: u32) -> &mut Self {
        self.simd(o);
        self.b.push(0);
        self.u(off)
    }
    pub fn vmem_lane(&mut self, o: u32, off: u32, lane: u8) -> &mut Self {
        self.vmem(o, off);
        self.b.push(lane);
        self
    }
    pub fn lane(&mut self, o: u32, lane: u8) -> &mut Self {
        self.simd(o);
        self.b.push(lane);
        self
    }
    pub fn shuffle(&mut self, m: [u8; 16]) -> &mut Self {
        self.simd(v::SHUFFLE);
        self.b.extend_from_slice(&m);
        self
    }
    /// 0xfc-prefixed (saturating truncation, bulk memory).
    pub fn fc(&mut self, o: u32) -> &mut Self {
        self.b.push(0xfc);
        self.u(o)
    }
    pub fn call(&mut self, f: u32) -> &mut Self {
        self.b.push(op::CALL);
        self.u(f)
    }
    /// Tail-calls `f`. Not if it is in another module, as numbers below `apart` are: WebKit on iOS 27.0
    /// to 27.2 crashes there (https://bugs.webkit.org/show_bug.cgi?id=325447).
    pub fn leave(&mut self, f: u32, apart: u32) -> &mut Self {
        if f < apart {
            self.call(f).op(op::RETURN)
        } else {
            self.op(op::RETURN_CALL).u(f)
        }
    }
    pub fn br(&mut self, d: u32) -> &mut Self {
        self.b.push(op::BR);
        self.u(d)
    }
    /// Marks the next `br_if` or `if` as unlikely.
    pub fn rarely(&mut self) -> &mut Self {
        self.cold.push(self.b.len() as u32);
        self
    }
    pub fn br_if(&mut self, d: u32) -> &mut Self {
        self.b.push(op::BR_IF);
        self.u(d)
    }
    /// `if` without results; `if_t` with one.
    pub fn if_(&mut self) -> &mut Self {
        self.b.push(op::IF);
        self.b.push(0x40);
        self
    }
    pub fn if_t(&mut self, t: u8) -> &mut Self {
        self.b.push(op::IF);
        self.b.push(t);
        self
    }
    pub fn else_(&mut self) -> &mut Self {
        self.op(op::ELSE)
    }
    pub fn end(&mut self) -> &mut Self {
        self.op(op::END)
    }
}

/// A module split into sections, so that things can be appended.
pub struct Module {
    pub sections: Vec<(u8, Vec<u8>)>,
}

pub fn read_uleb(b: &[u8], p: &mut usize) -> u64 {
    let (mut v, mut s) = (0u64, 0);
    loop {
        let x = b[*p];
        *p += 1;
        v |= ((x & 0x7f) as u64) << s;
        if x & 0x80 == 0 {
            return v;
        }
        s += 7;
    }
}

fn read_sleb(b: &[u8], p: &mut usize) -> i64 {
    let (mut v, mut s) = (0i64, 0);
    loop {
        let x = b[*p];
        *p += 1;
        v |= ((x & 0x7f) as i64) << s;
        s += 7;
        if x & 0x80 == 0 {
            if s < 64 && x & 0x40 != 0 {
                v |= -1i64 << s;
            }
            return v;
        }
    }
}

impl Module {
    pub fn parse(b: &[u8]) -> Module {
        assert!(b.starts_with(b"\0asm\x01\0\0\0"), "not a wasm module");
        let mut p = 8;
        let mut sections = vec![];
        while p < b.len() {
            let id = b[p];
            p += 1;
            let n = read_uleb(b, &mut p) as usize;
            sections.push((id, b[p..p + n].to_vec()));
            p += n;
        }
        Module { sections }
    }

    pub fn section(&self, id: u8) -> &[u8] {
        self.sections.iter().find(|s| s.0 == id).map(|s| &s.1[..]).unwrap_or(&[0])
    }

    pub fn count(&self, id: u8) -> u32 {
        read_uleb(self.section(id), &mut 0) as u32
    }

    /// Appends `n` encoded entries to a vector section, creating it if needed.
    pub fn append(&mut self, id: u8, n: u32, bytes: &[u8]) {
        // The order in which sections must appear; 12 (data count) comes before code.
        let rank = |id: u8| [1u8, 2, 3, 4, 5, 13, 6, 7, 8, 9, 12, 10, 11].iter().position(|&x| x == id).unwrap_or(99);
        if !self.sections.iter().any(|s| s.0 == id) {
            let at = self.sections.iter().position(|s| s.0 != 0 && rank(s.0) > rank(id)).unwrap_or(self.sections.len());
            self.sections.insert(at, (id, vec![0]));
        }
        let s = &mut self.sections.iter_mut().find(|s| s.0 == id).unwrap().1;
        let mut p = 0;
        let old = read_uleb(s, &mut p);
        let mut out = Vec::with_capacity(s.len() + bytes.len() + 5);
        uleb(&mut out, old + n as u64);
        out.extend_from_slice(&s[p..]);
        out.extend_from_slice(bytes);
        *s = out;
    }

    /// Inserts the custom section from `hints` before the code.
    pub fn hint(&mut self, bytes: Vec<u8>) {
        let at = self.sections.iter().position(|s| s.0 == 10).unwrap_or(self.sections.len());
        self.sections.insert(at, (0, bytes));
    }
    pub fn replace(&mut self, id: u8, bytes: Vec<u8>) {
        match self.sections.iter_mut().find(|s| s.0 == id) {
            Some(s) => s.1 = bytes,
            None => {
                self.append(id, 0, &[]);
                self.replace(id, bytes)
            }
        }
    }

    pub fn imported_funcs(&self) -> u32 {
        let s = self.section(2);
        let mut p = 0;
        let mut n = 0;
        for _ in 0..read_uleb(s, &mut p) {
            for _ in 0..2 {
                let l = read_uleb(s, &mut p) as usize;
                p += l;
            }
            assert_eq!(s[p], 0, "the kernel may only import functions");
            p += 1;
            read_uleb(s, &mut p);
            n += 1;
        }
        n
    }

    pub fn export(&self, name: &str) -> Option<(u8, u32)> {
        let s = self.section(7);
        let mut p = 0;
        for _ in 0..read_uleb(s, &mut p) {
            let l = read_uleb(s, &mut p) as usize;
            let nm = &s[p..p + l];
            p += l;
            let kind = s[p];
            p += 1;
            let idx = read_uleb(s, &mut p) as u32;
            if nm == name.as_bytes() {
                return Some((kind, idx));
            }
        }
        None
    }

    /// The value of an exported immutable i32 global: how statics are exported.
    pub fn address(&self, name: &str) -> u32 {
        let (k, idx) = self.export(name).unwrap_or_else(|| panic!("kernel has no `{name}`"));
        assert_eq!(k, 3);
        let s = self.section(6);
        let mut p = 0;
        for i in 0..read_uleb(s, &mut p) as u32 {
            p += 2;
            assert_eq!(s[p], 0x41);
            p += 1;
            let v = read_sleb(s, &mut p);
            p += 1;
            if i == idx {
                return v as u32;
            }
        }
        unreachable!()
    }

    pub fn func(&self, name: &str) -> u32 {
        let (k, i) = self.export(name).unwrap_or_else(|| panic!("kernel has no `{name}`"));
        assert_eq!(k, 0);
        i
    }

    /// Finds or adds a function type.
    pub fn typ(&mut self, params: &[u8], results: &[u8]) -> u32 {
        let mut want = vec![0x60];
        uleb(&mut want, params.len() as u64);
        want.extend_from_slice(params);
        uleb(&mut want, results.len() as u64);
        want.extend_from_slice(results);
        let s = self.section(1);
        let mut p = 0;
        let n = read_uleb(s, &mut p) as u32;
        for i in 0..n {
            let start = p;
            p += 1;
            for _ in 0..2 {
                let l = read_uleb(s, &mut p) as usize;
                p += l;
            }
            if s[start..p] == want[..] {
                return i;
            }
        }
        self.append(1, 1, &want);
        n
    }

    pub fn finish(&self) -> Vec<u8> {
        let cap: usize = 8 + self.sections.iter().map(|(_, s)| 6 + s.len()).sum::<usize>();
        let mut out = Vec::with_capacity(cap);
        out.extend_from_slice(b"\0asm\x01\0\0\0");
        for (id, s) in &self.sections {
            out.push(*id);
            uleb(&mut out, s.len() as u64);
            out.extend_from_slice(s);
        }
        out
    }
}

/// The `metadata.code.branch_hint` section, from functions in order, by number, with the offsets of
/// unlikely branches. Must precede the code section.
pub fn hints<'a>(funcs: impl Iterator<Item = (u32, &'a [u32])>) -> Vec<u8> {
    let (mut v, mut n) = (vec![], 0);
    for (f, cold) in funcs.filter(|x| !x.1.is_empty()) {
        n += 1;
        uleb(&mut v, f as u64);
        uleb(&mut v, cold.len() as u64);
        for &c in cold {
            uleb(&mut v, c as u64);
            v.extend([1, 0]);
        }
    }
    let name = "metadata.code.branch_hint";
    let mut s = vec![name.len() as u8];
    s.extend(name.bytes());
    uleb(&mut s, n);
    s.extend(v);
    s
}

/// Appends a code entry: local declarations as runs, then the body. Returns the length of the
/// declarations.
pub fn func_body(out: &mut Vec<u8>, locals: &[u8], body: &[u8]) -> u32 {
    if locals.is_empty() {
        uleb(out, 1 + body.len() as u64);
        out.push(0);
        out.extend_from_slice(body);
        return 1;
    }
    let mut head = [0u8; 64];
    let mut runs_n = 0u32;
    let mut i = 0;
    while i < locals.len() {
        let t = locals[i];
        while i < locals.len() && locals[i] == t {
            i += 1;
        }
        runs_n += 1;
    }
    if runs_n <= 16 {
        fn push_uleb(mut x: u64, dst: &mut [u8], p: &mut usize) {
            loop {
                let mut b = (x & 0x7f) as u8;
                x >>= 7;
                if x != 0 {
                    b |= 0x80;
                }
                dst[*p] = b;
                *p += 1;
                if x == 0 {
                    break;
                }
            }
        }
        let mut p = 0;
        push_uleb(runs_n as u64, &mut head, &mut p);
        let mut j = 0;
        while j < locals.len() {
            let t = locals[j];
            let s = j;
            while j < locals.len() && locals[j] == t {
                j += 1;
            }
            push_uleb((j - s) as u64, &mut head, &mut p);
            head[p] = t;
            p += 1;
        }
        uleb(out, (p + body.len()) as u64);
        out.extend_from_slice(&head[..p]);
        out.extend_from_slice(body);
        return p as u32;
    }
    let mut hv = Vec::with_capacity(runs_n as usize * 3 + 5);
    uleb(&mut hv, runs_n as u64);
    let mut j = 0;
    while j < locals.len() {
        let t = locals[j];
        let s = j;
        while j < locals.len() && locals[j] == t {
            j += 1;
        }
        uleb(&mut hv, (j - s) as u64);
        hv.push(t);
    }
    uleb(out, (hv.len() + body.len()) as u64);
    out.extend_from_slice(&hv);
    out.extend_from_slice(body);
    hv.len() as u32
}

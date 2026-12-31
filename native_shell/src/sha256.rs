//! Pure-Rust zero-dependency FIPS 180-4 SHA-256 helper shared across native crates.
//!
//! Used for:
//! - Duplicate file content verification (`sha256_edge_128k` + `sha256_file`)
//! - Hardlink merge safety verification (prevents overwriting same-size differing files)
//! - Junction repair conflict detection (same-size differing content)
//! - DPAPI per-profile endpoint binding fingerprint

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::OnceLock;

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

const H0: [u32; 8] = [
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
];

#[derive(Clone)]
pub struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha256 {
    pub fn new() -> Self {
        Self {
            state: H0,
            buf: [0u8; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let need = 64 - self.buf_len;
            let take = need.min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                compress(&mut self.state, &block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            compress(&mut self.state, &block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    pub fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_len.wrapping_mul(8);
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            for b in &mut self.buf[self.buf_len..64] {
                *b = 0;
            }
            let block = self.buf;
            compress(&mut self.state, &block);
            self.buf_len = 0;
        }
        for b in &mut self.buf[self.buf_len..56] {
            *b = 0;
        }
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buf;
        compress(&mut self.state, &block);

        let mut out = [0u8; 32];
        for (i, w) in self.state.iter().enumerate() {
            out[i * 4..(i + 1) * 4].copy_from_slice(&w.to_be_bytes());
        }
        out
    }
}

fn compress(state: &mut [u32; 8], block: &[u8; 64]) {
    let mut w = [0u32; 64];
    for i in 0..16 {
        w[i] = u32::from_be_bytes([
            block[i * 4],
            block[i * 4 + 1],
            block[i * 4 + 2],
            block[i * 4 + 3],
        ]);
    }
    for i in 16..64 {
        let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
        let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
    }

    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
    for i in 0..64 {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let ch = (e & f) ^ ((!e) & g);
        let temp1 = h.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let maj = (a & b) ^ (a & c) ^ (b & c);
        let temp2 = s0.wrapping_add(maj);

        h = g;
        g = f;
        f = e;
        e = d.wrapping_add(temp1);
        d = c;
        c = b;
        b = a;
        a = temp1.wrapping_add(temp2);
    }

    state[0] = state[0].wrapping_add(a);
    state[1] = state[1].wrapping_add(b);
    state[2] = state[2].wrapping_add(c);
    state[3] = state[3].wrapping_add(d);
    state[4] = state[4].wrapping_add(e);
    state[5] = state[5].wrapping_add(f);
    state[6] = state[6].wrapping_add(g);
    state[7] = state[7].wrapping_add(h);
}

pub fn to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}

pub fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    #[cfg(target_os = "windows")]
    {
        if let Some(d) = cng_sha256_oneshot(data) {
            return d;
        }
    }
    let mut h = Sha256::new();
    h.update(data);
    h.finalize()
}

pub fn sha256_hex(data: &[u8]) -> String {
    to_hex(&sha256_bytes(data))
}

#[cfg(target_os = "windows")]
mod cng {
    use super::OnceLock;

    type NtStatus = i32;
    type Handle = *mut core::ffi::c_void;

    #[link(name = "bcrypt")]
    extern "system" {
        fn BCryptOpenAlgorithmProvider(
            ph_algorithm: *mut Handle,
            psz_alg_id: *const u16,
            psz_implementation: *const u16,
            dw_flags: u32,
        ) -> NtStatus;
        fn BCryptGetProperty(
            h_object: Handle,
            psz_property: *const u16,
            pb_output: *mut u8,
            cb_output: u32,
            pcb_result: *mut u32,
            dw_flags: u32,
        ) -> NtStatus;
        fn BCryptCreateHash(
            h_algorithm: Handle,
            ph_hash: *mut Handle,
            pb_hash_object: *mut u8,
            cb_hash_object: u32,
            pb_secret: *const u8,
            cb_secret: u32,
            dw_flags: u32,
        ) -> NtStatus;
        fn BCryptHashData(h_hash: Handle, pb_input: *const u8, cb_input: u32, dw_flags: u32) -> NtStatus;
        fn BCryptFinishHash(h_hash: Handle, pb_output: *mut u8, cb_output: u32, dw_flags: u32) -> NtStatus;
        fn BCryptDestroyHash(h_hash: Handle) -> NtStatus;
    }

    struct AlgProvider {
        handle: usize,
        obj_len: usize,
    }

    fn alg() -> Option<&'static AlgProvider> {
        static PROV: OnceLock<Option<AlgProvider>> = OnceLock::new();
        PROV.get_or_init(|| {
            const BCRYPT_ALG_HANDLE_HMAC_FLAG: u32 = 0;
            let alg_id: Vec<u16> = "SHA256\0".encode_utf16().collect();
            let prop_len: Vec<u16> = "ObjectLength\0".encode_utf16().collect();
            let mut h: Handle = core::ptr::null_mut();
            if unsafe { BCryptOpenAlgorithmProvider(&mut h, alg_id.as_ptr(), core::ptr::null(), BCRYPT_ALG_HANDLE_HMAC_FLAG) } != 0 || h.is_null() {
                return None;
            }
            let mut obj_len_bytes = [0u8; 4];
            let mut ret = 0u32;
            let rc = unsafe {
                BCryptGetProperty(h, prop_len.as_ptr(), obj_len_bytes.as_mut_ptr(), 4, &mut ret, 0)
            };
            if rc != 0 || ret != 4 {
                return None;
            }
            let obj_len = u32::from_le_bytes(obj_len_bytes) as usize;
            if obj_len == 0 || obj_len > 65_536 {
                return None;
            }
            Some(AlgProvider { handle: h as usize, obj_len })
        })
        .as_ref()
    }

    pub struct CngHasher {
        handle: Handle,
        _obj: Vec<u8>,
    }

    impl CngHasher {
        pub fn new() -> Option<Self> {
            let p = alg()?;
            let mut obj = vec![0u8; p.obj_len];
            let mut h: Handle = core::ptr::null_mut();
            let rc = unsafe {
                BCryptCreateHash(
                    p.handle as Handle,
                    &mut h,
                    obj.as_mut_ptr(),
                    obj.len() as u32,
                    core::ptr::null(),
                    0,
                    0,
                )
            };
            if rc != 0 || h.is_null() {
                None
            } else {
                Some(Self { handle: h, _obj: obj })
            }
        }

        pub fn update(&mut self, data: &[u8]) -> bool {
            let mut off = 0usize;
            while off < data.len() {
                let chunk = (data.len() - off).min(u32::MAX as usize);
                if unsafe { BCryptHashData(self.handle, data[off..].as_ptr(), chunk as u32, 0) } != 0 {
                    return false;
                }
                off += chunk;
            }
            true
        }

        pub fn finish(self) -> Option<[u8; 32]> {
            let mut out = [0u8; 32];
            let rc = unsafe { BCryptFinishHash(self.handle, out.as_mut_ptr(), 32, 0) };
            if rc == 0 { Some(out) } else { None }
        }
    }

    impl Drop for CngHasher {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                unsafe { BCryptDestroyHash(self.handle) };
            }
        }
    }
}

#[cfg(target_os = "windows")]
fn cng_sha256_oneshot(data: &[u8]) -> Option<[u8; 32]> {
    let mut h = cng::CngHasher::new()?;
    if !h.update(data) {
        return None;
    }
    h.finish()
}

fn open_sequential_read(path: &Path) -> Result<File, String> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_SEQUENTIAL_SCAN: u32 = 0x0800_0000;
        OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_SEQUENTIAL_SCAN)
            .open(path)
            .map_err(|e| format!("打开文件失败: {e}"))
    }
    #[cfg(not(target_os = "windows"))]
    {
        OpenOptions::new()
            .read(true)
            .open(path)
            .map_err(|e| format!("打开文件失败: {e}"))
    }
}

fn read_up_to(f: &mut File, buf: &mut [u8]) -> Result<usize, String> {
    let mut total = 0usize;
    while total < buf.len() {
        let n = f.read(&mut buf[total..]).map_err(|e| format!("读取文件失败: {e}"))?;
        if n == 0 {
            break;
        }
        total += n;
    }
    Ok(total)
}

/// Streams a file with a 1 MiB buffer (`FILE_FLAG_SEQUENTIAL_SCAN` + Windows CNG hardware SHA-NI/AVX2)
/// and returns lowercase hex SHA-256. Falls back transparently to pure-Rust `Sha256` if CNG fails.
pub fn sha256_file(path: &Path) -> Result<String, String> {
    let mut f = open_sequential_read(path)?;
    let mut buf = vec![0u8; 1024 * 1024];
    #[cfg(target_os = "windows")]
    {
        if let Some(mut ch) = cng::CngHasher::new() {
            let mut ok = true;
            loop {
                let n = f.read(&mut buf).map_err(|e| format!("读取文件失败: {e}"))?;
                if n == 0 {
                    break;
                }
                if !ch.update(&buf[..n]) {
                    ok = false;
                    break;
                }
            }
            if ok {
                if let Some(digest) = ch.finish() {
                    return Ok(to_hex(&digest));
                }
            }
            let _ = f.seek(SeekFrom::Start(0));
        }
    }
    let mut h = Sha256::new();
    loop {
        let n = f.read(&mut buf).map_err(|e| format!("读取文件失败: {e}"))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(to_hex(&h.finalize()))
}

/// Fast partial fingerprint: SHA-256 of file length + first 64 KiB + last 64 KiB (short-read safe).
pub fn sha256_edge_128k(path: &Path, known_size: u64) -> Result<String, String> {
    const CHUNK: u64 = 64 * 1024;
    let mut f = open_sequential_read(path)?;
    let mut buf = vec![0u8; CHUNK as usize];
    let head = read_up_to(&mut f, &mut buf)?;
    let mut tail_buf = Vec::new();
    let tail_len = if known_size > CHUNK {
        let tail_start = known_size.saturating_sub(CHUNK);
        f.seek(SeekFrom::Start(tail_start))
            .map_err(|e| format!("定位尾部失败: {e}"))?;
        tail_buf.resize(CHUNK as usize, 0);
        read_up_to(&mut f, &mut tail_buf)?
    } else {
        0
    };
    #[cfg(target_os = "windows")]
    {
        if let Some(mut ch) = cng::CngHasher::new() {
            if ch.update(&known_size.to_le_bytes())
                && ch.update(&buf[..head])
                && ch.update(&tail_buf[..tail_len])
            {
                if let Some(digest) = ch.finish() {
                    return Ok(to_hex(&digest));
                }
            }
        }
    }
    let mut h = Sha256::new();
    h.update(&known_size.to_le_bytes());
    h.update(&buf[..head]);
    if tail_len > 0 {
        h.update(&tail_buf[..tail_len]);
    }
    Ok(to_hex(&h.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_nist_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        let fp = std::env::temp_dir().join(format!("tidydrive_sha256_test_{}.bin", std::process::id()));
        let payload: Vec<u8> = (0usize..(2 * 1024 * 1024 + 137)).map(|i| (i.wrapping_mul(31) & 0xFF) as u8).collect();
        std::fs::write(&fp, &payload).unwrap();
        let mut pure = Sha256::new();
        pure.update(&payload);
        let pure_hex = to_hex(&pure.finalize());
        assert_eq!(sha256_file(&fp).unwrap(), pure_hex, "CNG sha256_file must match pure Rust SHA-256");
        assert_eq!(sha256_hex(&payload), pure_hex, "CNG sha256_hex must match pure Rust SHA-256");
        let e1 = sha256_edge_128k(&fp, payload.len() as u64).unwrap();
        assert_eq!(e1.len(), 64);
        let mut edge_pure = Sha256::new();
        edge_pure.update(&(payload.len() as u64).to_le_bytes());
        edge_pure.update(&payload[..64 * 1024]);
        edge_pure.update(&payload[payload.len() - 64 * 1024..]);
        assert_eq!(e1, to_hex(&edge_pure.finalize()));
        let _ = std::fs::remove_file(&fp);
    }
}

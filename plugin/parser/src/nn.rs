//! Weight loading and the layer kinds both halves of the model use.
//! Large matrices stay in the storage dtype (f16 by default, so two runs
//! fit in about 250 MB) or, with Options::q8, load from a 64-byte-aligned
//! read-only mmap cache (`model.q8.cache`, format SXQ8v2): encoder matrices
//! and token embeddings stay memory-mapped in Q8_0, decoder 2D weights stay
//! memory-mapped in F32, and macOS matmuls call Accelerate's `cblas_sgemm`
//! directly with a TLS dequant scratch buffer (zero weight Tensor copies).

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use anyhow::{anyhow, bail, Result};
use candle_core::quantized::{GgmlDType, QTensor};
use candle_core::{DType, Device, Module, Storage, Tensor};
use candle_nn::LayerNorm;
use half::{f16, slice::HalfFloatSliceExt};
use serde::{Deserialize, Serialize};

const CACHE_MAGIC: &[u8; 6] = b"SXQ8v2";
const CACHE_ALIGN: u64 = 64;
const EMB_KEY: &str = "hf.embeddings.tok_embeddings.weight";

fn align_up(v: u64, align: u64) -> u64 {
    (v + align - 1) & !(align - 1)
}

#[allow(unsafe_code)]
mod sys {
    use std::path::Path;

    use anyhow::{bail, Result};

    #[cfg(unix)]
    pub struct ReadOnlyMmap {
        ptr: *const u8,
        len: usize,
    }

    #[cfg(unix)]
    // SAFETY: Mapping is immutable (PROT_READ | MAP_PRIVATE) until Drop calls munmap.
    unsafe impl Send for ReadOnlyMmap {}
    #[cfg(unix)]
    // SAFETY: Same as Send — shared read-only access only.
    unsafe impl Sync for ReadOnlyMmap {}

    #[cfg(unix)]
    impl ReadOnlyMmap {
        pub fn open(path: &Path) -> Result<Self> {
            use std::fs::File;
            use std::os::unix::io::AsRawFd;

            let f = File::open(path)?;
            let len = f.metadata()?.len() as usize;
            if len == 0 {
                bail!("{}: cache file is empty", path.display());
            }
            if len > isize::MAX as usize {
                bail!("{}: cache file too large to mmap", path.display());
            }
            // SAFETY: len > 0 and fits in isize; fd is open during mmap.
            // Kernel retains mapping validity after File closes on drop.
            let ptr = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    len,
                    libc::PROT_READ,
                    libc::MAP_PRIVATE,
                    f.as_raw_fd(),
                    0,
                )
            };
            if ptr == libc::MAP_FAILED {
                bail!(
                    "{}: mmap failed: {}",
                    path.display(),
                    std::io::Error::last_os_error()
                );
            }
            Ok(Self { ptr: ptr.cast::<u8>(), len })
        }

        pub fn as_bytes(&self) -> &[u8] {
            // SAFETY: ptr is valid and immutable for len bytes until Drop.
            unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
        }

        pub fn f32_slice(&self, off: usize, count: usize) -> Result<&[f32]> {
            let nbytes = count
                .checked_mul(4)
                .ok_or_else(|| anyhow::anyhow!("f32 slice overflow"))?;
            let end = off
                .checked_add(nbytes)
                .ok_or_else(|| anyhow::anyhow!("f32 offset overflow"))?;
            if end > self.len {
                bail!("mapped f32 tensor out of bounds");
            }
            let addr = (self.ptr as usize) + off;
            if !addr.is_multiple_of(std::mem::align_of::<f32>()) {
                bail!("mapped f32 tensor is not 4-byte aligned");
            }
            // SAFETY: range is within [ptr, ptr+len), properly aligned for f32,
            // and immutable for the lifetime of self.
            Ok(unsafe { std::slice::from_raw_parts(addr as *const f32, count) })
        }
    }

    #[cfg(unix)]
    impl Drop for ReadOnlyMmap {
        fn drop(&mut self) {
            // SAFETY: ptr and len originate from a successful libc::mmap call.
            unsafe {
                let _ = libc::munmap(self.ptr.cast_mut().cast::<libc::c_void>(), self.len);
            }
        }
    }

    #[cfg(target_os = "macos")]
    #[link(name = "Accelerate", kind = "framework")]
    extern "C" {
        fn cblas_sgemm(
            order: libc::c_int,
            trans_a: libc::c_int,
            trans_b: libc::c_int,
            m: libc::c_int,
            n: libc::c_int,
            k: libc::c_int,
            alpha: f32,
            a: *const f32,
            lda: libc::c_int,
            b: *const f32,
            ldb: libc::c_int,
            beta: f32,
            c: *mut f32,
            ldc: libc::c_int,
        );
        fn cblas_sgemv(
            order: libc::c_int,
            trans_a: libc::c_int,
            m: libc::c_int,
            n: libc::c_int,
            alpha: f32,
            a: *const f32,
            lda: libc::c_int,
            x: *const f32,
            incx: libc::c_int,
            beta: f32,
            y: *mut f32,
            incy: libc::c_int,
        );
    }

    /// Computes y (m) = A (m, k) * x (k) via Apple Accelerate `cblas_sgemv`
    /// (lower dispatch overhead than `cblas_sgemm` for single-step decoder).
    #[cfg(target_os = "macos")]
    pub fn sgemv_n(m: usize, k: usize, a: &[f32], x: &[f32], y: &mut [f32]) -> Result<()> {
        if m == 0 || k == 0 {
            y.fill(0.0);
            return Ok(());
        }
        if a.len() < m * k || x.len() < k || y.len() < m {
            bail!("sgemv_n slice length mismatch: m={m} k={k}");
        }
        let (mi, ki) = (libc::c_int::try_from(m)?, libc::c_int::try_from(k)?);
        const CBLAS_ROW_MAJOR: libc::c_int = 101;
        const CBLAS_NO_TRANS: libc::c_int = 111;
        // SAFETY: All slices are validated to cover m*k, k, and m f32 elements,
        // dimensions fit in c_int, and y does not alias a or x.
        unsafe {
            cblas_sgemv(
                CBLAS_ROW_MAJOR,
                CBLAS_NO_TRANS,
                mi,
                ki,
                1.0,
                a.as_ptr(),
                ki,
                x.as_ptr(),
                1,
                0.0,
                y.as_mut_ptr(),
                1,
            );
        }
        Ok(())
    }

    /// Computes C (m, n) = A (m, k) * B (n, k)^T via Apple Accelerate AMX.
    #[cfg(target_os = "macos")]
    pub fn sgemm_nt(m: usize, n: usize, k: usize, a: &[f32], b: &[f32], c: &mut [f32]) -> Result<()> {
        sgemm_nt_strided(m, n, k, a, b, c, n)
    }

    /// Computes C_tile (m, nb) = A (m, k) * B (nb, k)^T into row-major C with
    /// explicit row stride `ldc` (allows tiling output columns in L1/L2 cache).
    #[cfg(target_os = "macos")]
    pub fn sgemm_nt_strided(
        m: usize,
        nb: usize,
        k: usize,
        a: &[f32],
        b: &[f32],
        c: &mut [f32],
        ldc: usize,
    ) -> Result<()> {
        if m == 0 || nb == 0 || k == 0 {
            return Ok(());
        }
        let need_c = (m - 1)
            .checked_mul(ldc)
            .and_then(|v| v.checked_add(nb))
            .ok_or_else(|| anyhow::anyhow!("sgemm_nt_strided overflow"))?;
        if a.len() < m * k || b.len() < nb * k || c.len() < need_c || ldc < nb {
            bail!("sgemm_nt_strided slice length mismatch: m={m} nb={nb} k={k} ldc={ldc}");
        }
        let (mi, ni, ki, ldci) = (
            libc::c_int::try_from(m)?,
            libc::c_int::try_from(nb)?,
            libc::c_int::try_from(k)?,
            libc::c_int::try_from(ldc)?,
        );
        const CBLAS_ROW_MAJOR: libc::c_int = 101;
        const CBLAS_NO_TRANS: libc::c_int = 111;
        const CBLAS_TRANS: libc::c_int = 112;
        // SAFETY: All slices are validated to cover m*k, nb*k, and (m-1)*ldc+nb
        // f32 elements, dimensions fit in c_int, and c does not alias a or b.
        unsafe {
            cblas_sgemm(
                CBLAS_ROW_MAJOR,
                CBLAS_NO_TRANS,
                CBLAS_TRANS,
                mi,
                ni,
                ki,
                1.0,
                a.as_ptr(),
                ki,
                b.as_ptr(),
                ki,
                0.0,
                c.as_mut_ptr(),
                ldci,
            );
        }
        Ok(())
    }
}

pub struct Weights {
    map: HashMap<String, Tensor>,
    quant: HashMap<String, Q8>,
    #[cfg(unix)]
    mapped_f32: HashMap<String, MappedF32>,
    dtype: DType,
}

#[derive(Deserialize)]
struct Entry {
    dtype: String,
    shape: Vec<usize>,
    data_offsets: (usize, usize),
}

#[derive(Serialize, Deserialize)]
struct CacheHeader {
    src_len: u64,
    src_mtime_s: u64,
    entries: Vec<CacheEntry>,
}

#[derive(Serialize, Deserialize)]
struct CacheEntry {
    name: String,
    /// 0 = Q8_0 matrix, 1 = Q8_0 embedding, 2 = F32 dense tensor.
    kind: u8,
    shape: Vec<usize>,
    offset: u64,
    len: u64,
}

fn src_stamp(path: &Path) -> Option<(u64, u64)> {
    let md = std::fs::metadata(path).ok()?;
    let mtime = md.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs();
    Some((md.len(), mtime))
}

fn cache_path_for(safetensors_path: &Path) -> std::path::PathBuf {
    safetensors_path.with_file_name("model.q8.cache")
}

impl Weights {
    /// Reads an f16 safetensors file tensor by tensor straight into the
    /// tensors' own buffers. When `q8` is true, tries the 64-byte-aligned
    /// memory-mapped binary cache (`model.q8.cache`, SXQ8v2) next to
    /// `model.safetensors`: encoder Q8_0 weights, token embeddings, and
    /// decoder 2D F32 weights stay read-only mmap-backed with zero heap copy.
    pub fn load(path: &Path, dtype: DType, q8: bool) -> Result<Self> {
        if q8 {
            if let Some(w) = Self::try_load_cache(path, dtype) {
                return Ok(w);
            }
        }
        let mut f = File::open(path)?;
        let mut len = [0u8; 8];
        f.read_exact(&mut len)?;
        let mut header = vec![0u8; u64::from_le_bytes(len) as usize];
        f.read_exact(&mut header)?;
        let mut entries: Vec<(String, Entry)> =
            serde_json::from_slice::<HashMap<String, serde_json::Value>>(&header)?
                .into_iter()
                .filter(|(k, _)| k != "__metadata__")
                .map(|(k, v)| Ok((k, serde_json::from_value(v)?)))
                .collect::<Result<_>>()?;
        entries.sort_by_key(|(_, e)| e.data_offsets.0);
        let base = 8 + header.len() as u64;
        let mut map = HashMap::with_capacity(entries.len());
        let mut quant = HashMap::new();
        for (name, e) in entries {
            if e.dtype != "F16" {
                bail!("{name}: dtype {} (export writes F16)", e.dtype);
            }
            let n: usize = e.shape.iter().product();
            if e.data_offsets.1 - e.data_offsets.0 != 2 * n {
                bail!("{name}: byte range does not match shape");
            }
            f.seek(SeekFrom::Start(base + e.data_offsets.0 as u64))?;
            let mut v = vec![f16::ZERO; n];
            f.read_exact(bytemuck::cast_slice_mut(&mut v))?;
            let t = Tensor::from_vec(v, e.shape, &Device::Cpu)?;
            if q8 && name.starts_with("hf.") && t.rank() == 2 {
                quant.insert(name, Q8::quantize(&t)?);
            } else {
                map.insert(name, t);
            }
        }
        let mut w = Self {
            map,
            quant,
            #[cfg(unix)]
            mapped_f32: HashMap::new(),
            dtype,
        };
        if q8 {
            if let Some(stamp) = src_stamp(path) {
                let cpath = cache_path_for(path);
                if write_q8_cache(&cpath, stamp, &w.quant, &w.map).is_ok() {
                    if let Some(cached) = Self::try_load_cache(path, dtype) {
                        w = cached;
                    }
                }
            }
        }
        Ok(w)
    }

    #[cfg(unix)]
    fn try_load_cache(src_path: &Path, dtype: DType) -> Option<Self> {
        let (src_len, src_mtime_s) = src_stamp(src_path)?;
        let cpath = cache_path_for(src_path);
        let mmap = Arc::new(sys::ReadOnlyMmap::open(&cpath).ok()?);
        let bytes = mmap.as_bytes();
        if bytes.len() < 10 || &bytes[..6] != CACHE_MAGIC {
            return None;
        }
        let hlen = u32::from_le_bytes([bytes[6], bytes[7], bytes[8], bytes[9]]) as usize;
        let hdr_end = 10usize.checked_add(hlen)?;
        let hdr: CacheHeader = serde_json::from_slice(bytes.get(10..hdr_end)?).ok()?;
        if hdr.src_len != src_len || hdr.src_mtime_s != src_mtime_s {
            return None;
        }
        let data_base = align_up(hdr_end as u64, CACHE_ALIGN);
        let mut map = HashMap::new();
        let mut quant = HashMap::new();
        let mut mapped_f32 = HashMap::new();
        for e in hdr.entries {
            let abs_off = data_base.checked_add(e.offset)? as usize;
            let len = e.len as usize;
            let end = abs_off.checked_add(len)?;
            if end > bytes.len() {
                return None;
            }
            match e.kind {
                0 | 1 => {
                    if e.shape.len() != 2 {
                        return None;
                    }
                    let (rows, cols) = (e.shape[0], e.shape[1]);
                    if cols % Q8_BLOCK != 0 || rows * (cols / Q8_BLOCK * Q8_BYTES) != len {
                        return None;
                    }
                    quant.insert(
                        e.name,
                        Q8::Mapped {
                            mmap: Arc::clone(&mmap),
                            off: abs_off,
                            len,
                            rows,
                            cols,
                        },
                    );
                }
                2 => {
                    let count: usize = e.shape.iter().product();
                    if len != count * 4 {
                        return None;
                    }
                    let keep_mapped = e.shape.len() == 2
                        && e.name.ends_with(".weight")
                        && e.name != "tgt.weight"
                        && e.name != "tpos.weight";
                    if keep_mapped {
                        // Validate alignment once at load.
                        mmap.f32_slice(abs_off, count).ok()?;
                        mapped_f32.insert(
                            e.name,
                            MappedF32 {
                                mmap: Arc::clone(&mmap),
                                off: abs_off,
                                rows: e.shape[0],
                                cols: e.shape[1],
                            },
                        );
                    } else {
                        let vals = mmap.f32_slice(abs_off, count).ok()?;
                        map.insert(
                            e.name,
                            Tensor::from_slice(vals, e.shape, &Device::Cpu).ok()?,
                        );
                    }
                }
                _ => return None,
            }
        }
        Some(Self { map, quant, mapped_f32, dtype })
    }

    #[cfg(not(unix))]
    fn try_load_cache(_src_path: &Path, _dtype: DType) -> Option<Self> {
        None
    }

    /// Storage dtype for the matrices taken from now on.
    pub fn set_dtype(&mut self, dtype: DType) {
        self.dtype = dtype;
    }

    pub fn has(&self, name: &str) -> bool {
        #[cfg(unix)]
        if self.mapped_f32.contains_key(name) {
            return true;
        }
        self.map.contains_key(name) || self.quant.contains_key(name)
    }

    fn take(&mut self, name: &str) -> Result<Tensor> {
        self.map
            .remove(name)
            .ok_or_else(|| anyhow!("missing tensor {name}"))
    }

    /// Large matrix in the storage dtype (dense tensor path).
    pub fn mat(&mut self, name: &str) -> Result<Tensor> {
        let t = self.take(name)?;
        Ok(if t.dtype() == self.dtype {
            t
        } else {
            t.to_dtype(self.dtype)?
        })
    }

    /// Takes a 2D weight matrix without copying mapped F32 or Q8_0 data.
    pub fn take_mat(&mut self, name: &str) -> Result<Mat> {
        if let Some(q) = self.quant.remove(name) {
            return Ok(Mat::Q8(q));
        }
        #[cfg(unix)]
        if let Some(m) = self.mapped_f32.remove(name) {
            return Ok(Mat::MappedF32(m));
        }
        Ok(Mat::Dense(self.mat(name)?.contiguous()?))
    }

    /// Small tensor (bias, norm, position table) in f32.
    pub fn f32(&mut self, name: &str) -> Result<Tensor> {
        Ok(self.take(name)?.to_dtype(DType::F32)?)
    }

    pub fn f32_vec(&mut self, name: &str) -> Result<Vec<f32>> {
        let t = self.f32(name)?.contiguous()?;
        Ok(t.to_vec1::<f32>()?)
    }

    /// Flat f32 copy of a 1D or 2D tensor (used once at load for small decoder tables/norms).
    pub fn f32_flat(&mut self, name: &str) -> Result<(Vec<usize>, Vec<f32>)> {
        let t = self.f32(name)?.contiguous()?;
        let dims = t.dims().to_vec();
        let vals = t.flatten_all()?.to_vec1::<f32>()?;
        Ok((dims, vals))
    }

    pub fn lin(&mut self, prefix: &str, bias: bool) -> Result<Lin> {
        let name = format!("{prefix}.weight");
        let b = if bias {
            Some(self.f32_vec(&format!("{prefix}.bias"))?)
        } else {
            None
        };
        let w = self.take_mat(&name)?;
        Ok(Lin { w, b })
    }

    /// Token embedding table: memory-mapped Q8_0 rows when cached, else owned Q8_0 or dense.
    pub fn emb(&mut self, name: &str) -> Result<Emb> {
        Ok(match self.quant.remove(name) {
            Some(q) => Emb::Q8(q),
            None => Emb::Dense(self.mat(name)?),
        })
    }

    pub fn ln(&mut self, prefix: &str, bias: bool, eps: f64) -> Result<LayerNorm> {
        let w = self.f32(&format!("{prefix}.weight"))?;
        Ok(if bias {
            LayerNorm::new(w, self.f32(&format!("{prefix}.bias"))?, eps)
        } else {
            LayerNorm::new_no_bias(w, eps)
        })
    }
}

/// ggml Q8_0: blocks of 32 weights, an f16 scale then 32 i8.
const Q8_BLOCK: usize = 32;
const Q8_BYTES: usize = 34;

/// A contiguous tensor in f32: as stored, or an f16 one widened with half's
/// SIMD slice conversion (candle's to_dtype converts one element at a time
/// and took half the parse time).
fn widen(t: &Tensor) -> Result<Tensor> {
    if t.dtype() == DType::F32 {
        return Ok(t.clone());
    }
    let n = t.elem_count();
    let (st, layout) = t.storage_and_layout();
    let Storage::Cpu(cpu) = &*st else {
        bail!("parser weights live on the CPU");
    };
    let from = layout.start_offset();
    let src = &cpu.as_slice::<f16>()?[from..from + n];
    let mut dst = vec![0f32; n];
    src.convert_to_f32_slice(&mut dst);
    Ok(Tensor::from_vec(dst, t.shape(), &Device::Cpu)?)
}

/// Zero-copy slice of a read-only memory-mapped F32 weight matrix `(rows, cols)`.
#[cfg(unix)]
#[derive(Clone)]
pub struct MappedF32 {
    mmap: Arc<sys::ReadOnlyMmap>,
    off: usize,
    rows: usize,
    cols: usize,
}

#[cfg(unix)]
impl MappedF32 {
    fn as_f32(&self) -> Result<&[f32]> {
        self.mmap.f32_slice(self.off, self.rows * self.cols)
    }

    fn slice_rows(&self, from: usize, n: usize) -> Result<Self> {
        if from + n > self.rows {
            bail!("MappedF32 row slice {from}..{} outside {} rows", from + n, self.rows);
        }
        Ok(Self {
            mmap: Arc::clone(&self.mmap),
            off: self.off + from * self.cols * 4,
            rows: n,
            cols: self.cols,
        })
    }
}

/// A matrix in ggml Q8_0 blocks, quantised by candle (QTensor::quantize, the
/// rounding lean.py simulates) and dequantised here row by row.
pub enum Q8 {
    Owned {
        data: Vec<u8>,
        rows: usize,
        cols: usize,
    },
    #[cfg(unix)]
    Mapped {
        mmap: Arc<sys::ReadOnlyMmap>,
        off: usize,
        len: usize,
        rows: usize,
        cols: usize,
    },
}

impl Q8 {
    fn quantize(w: &Tensor) -> Result<Self> {
        let (rows, cols) = w.dims2()?;
        if cols % Q8_BLOCK != 0 {
            bail!("Q8_0 needs rows of a multiple of {Q8_BLOCK}, got {cols}");
        }
        let mut data = Vec::with_capacity(rows * cols / Q8_BLOCK * Q8_BYTES);
        for r in (0..rows).step_by(1024) {
            // in chunks, so no 50 MB f32 copy of the embedding is ever alive
            let part = widen(&w.narrow(0, r, 1024.min(rows - r))?.contiguous()?)?;
            data.extend_from_slice(&QTensor::quantize(&part, GgmlDType::Q8_0)?.data()?);
        }
        Ok(Self::Owned { data, rows, cols })
    }

    fn dims(&self) -> (usize, usize) {
        match self {
            Q8::Owned { rows, cols, .. } => (*rows, *cols),
            #[cfg(unix)]
            Q8::Mapped { rows, cols, .. } => (*rows, *cols),
        }
    }

    fn as_bytes(&self) -> &[u8] {
        match self {
            Q8::Owned { data, .. } => data.as_slice(),
            #[cfg(unix)]
            Q8::Mapped { mmap, off, len, .. } => &mmap.as_bytes()[*off..*off + *len],
        }
    }

    fn row_bytes(&self) -> usize {
        self.dims().1 / Q8_BLOCK * Q8_BYTES
    }

    /// Writes whole blocks into `out` (len = blocks * 32). Uses a static
    /// 65,536-entry f16->f32 LUT and hardware NEON widening on aarch64.
    fn dequant_into(bytes: &[u8], out: &mut [f32]) {
        static F16_LUT: std::sync::OnceLock<Vec<f32>> = std::sync::OnceLock::new();
        let lut = F16_LUT.get_or_init(|| {
            (0..=u16::MAX).map(|i| f16::from_bits(i).to_f32()).collect()
        });
        let (blocks, _) = bytes.as_chunks::<Q8_BYTES>();
        let (outs, _) = out.as_chunks_mut::<Q8_BLOCK>();
        #[cfg(target_arch = "aarch64")]
        #[allow(unsafe_code)]
        {
            use std::arch::aarch64::{
                vcvtq_f32_s32, vld1q_s8, vmovl_high_s16, vmovl_high_s8, vmovl_s16, vmovl_s8,
                vmulq_n_f32, vst1q_f32,
            };
            for (b, o) in blocks.iter().zip(outs) {
                let d = lut[usize::from(u16::from_le_bytes([b[0], b[1]]))];
                // SAFETY: b has length 34 (reads bytes 2..34) and o has length 32 f32s.
                unsafe {
                    let q0 = vld1q_s8(b.as_ptr().add(2).cast::<i8>());
                    let q1 = vld1q_s8(b.as_ptr().add(18).cast::<i8>());
                    let lo0 = vmovl_s8(std::arch::aarch64::vget_low_s8(q0));
                    let hi0 = vmovl_high_s8(q0);
                    let lo1 = vmovl_s8(std::arch::aarch64::vget_low_s8(q1));
                    let hi1 = vmovl_high_s8(q1);
                    let p = o.as_mut_ptr();
                    vst1q_f32(p, vmulq_n_f32(vcvtq_f32_s32(vmovl_s16(std::arch::aarch64::vget_low_s16(lo0))), d));
                    vst1q_f32(p.add(4), vmulq_n_f32(vcvtq_f32_s32(vmovl_high_s16(lo0)), d));
                    vst1q_f32(p.add(8), vmulq_n_f32(vcvtq_f32_s32(vmovl_s16(std::arch::aarch64::vget_low_s16(hi0))), d));
                    vst1q_f32(p.add(12), vmulq_n_f32(vcvtq_f32_s32(vmovl_high_s16(hi0)), d));
                    vst1q_f32(p.add(16), vmulq_n_f32(vcvtq_f32_s32(vmovl_s16(std::arch::aarch64::vget_low_s16(lo1))), d));
                    vst1q_f32(p.add(20), vmulq_n_f32(vcvtq_f32_s32(vmovl_high_s16(lo1)), d));
                    vst1q_f32(p.add(24), vmulq_n_f32(vcvtq_f32_s32(vmovl_s16(std::arch::aarch64::vget_low_s16(hi1))), d));
                    vst1q_f32(p.add(28), vmulq_n_f32(vcvtq_f32_s32(vmovl_high_s16(hi1)), d));
                }
            }
        }
        #[cfg(not(target_arch = "aarch64"))]
        for (b, o) in blocks.iter().zip(outs) {
            let d = lut[usize::from(u16::from_le_bytes([b[0], b[1]]))];
            for (x, &q) in o.iter_mut().zip(&b[2..]) {
                *x = d * f32::from(q as i8);
            }
        }
    }

    fn rows_f32(&self, ids: &[u32]) -> Result<Tensor> {
        let (rows, cols) = self.dims();
        let n = self.row_bytes();
        let data = self.as_bytes();
        let mut out = vec![0f32; ids.len() * cols];
        for (i, &id) in ids.iter().enumerate() {
            let r = id as usize * n;
            let bytes = data
                .get(r..r + n)
                .ok_or_else(|| anyhow!("row {id} outside a {rows}-row matrix"))?;
            Self::dequant_into(bytes, &mut out[i * cols..(i + 1) * cols]);
        }
        Ok(Tensor::from_vec(out, (ids.len(), cols), &Device::Cpu)?)
    }

    #[cfg(not(target_os = "macos"))]
    fn all_f32(&self) -> Result<Tensor> {
        let (rows, cols) = self.dims();
        let n = rows * cols;
        let mut buf = vec![0f32; n];
        Self::dequant_into(self.as_bytes(), &mut buf);
        Ok(Tensor::from_vec(buf, (rows, cols), &Device::Cpu)?)
    }
}

fn write_q8_cache(
    cpath: &Path,
    (src_len, src_mtime_s): (u64, u64),
    quant: &HashMap<String, Q8>,
    map: &HashMap<String, Tensor>,
) -> Result<()> {
    let mut entries = Vec::with_capacity(quant.len() + map.len());
    let mut blobs: Vec<(u64, Vec<u8>)> = Vec::with_capacity(quant.len() + map.len());
    let mut offset = 0u64;
    let mut qkeys: Vec<&String> = quant.keys().collect();
    qkeys.sort();
    for name in qkeys {
        let q = &quant[name];
        let (rows, cols) = q.dims();
        let kind = if name == EMB_KEY { 1u8 } else { 0u8 };
        let data = q.as_bytes().to_vec();
        let len = data.len() as u64;
        offset = align_up(offset, CACHE_ALIGN);
        entries.push(CacheEntry {
            name: name.clone(),
            kind,
            shape: vec![rows, cols],
            offset,
            len,
        });
        blobs.push((offset, data));
        offset += len;
    }
    let mut mkeys: Vec<&String> = map.keys().collect();
    mkeys.sort();
    for name in mkeys {
        let t = widen(&map[name].contiguous()?)?;
        let vals = t.flatten_all()?.to_vec1::<f32>()?;
        let bytes = bytemuck::cast_slice::<f32, u8>(&vals).to_vec();
        let len = bytes.len() as u64;
        offset = align_up(offset, CACHE_ALIGN);
        entries.push(CacheEntry {
            name: name.clone(),
            kind: 2,
            shape: t.dims().to_vec(),
            offset,
            len,
        });
        blobs.push((offset, bytes));
        offset += len;
    }
    let hdr = CacheHeader { src_len, src_mtime_s, entries };
    let hbytes = serde_json::to_vec(&hdr)?;
    let hdr_end = 10u64 + hbytes.len() as u64;
    let data_base = align_up(hdr_end, CACHE_ALIGN);
    let tmp = cpath.with_extension("cache.tmp");
    let mut out = File::create(&tmp)?;
    out.write_all(CACHE_MAGIC)?;
    out.write_all(&(hbytes.len() as u32).to_le_bytes())?;
    out.write_all(&hbytes)?;
    let zeros = [0u8; CACHE_ALIGN as usize];
    let mut cur = hdr_end;
    if cur < data_base {
        out.write_all(&zeros[..(data_base - cur) as usize])?;
        cur = data_base;
    }
    for (rel_off, b) in blobs {
        let target = data_base + rel_off;
        if target > cur {
            out.write_all(&zeros[..(target - cur) as usize])?;
            cur = target;
        }
        out.write_all(&b)?;
        cur += b.len() as u64;
    }
    out.flush()?;
    drop(out);
    std::fs::rename(&tmp, cpath)?;
    Ok(())
}

pub enum Emb {
    Dense(Tensor),
    Q8(Q8),
}

impl Emb {
    /// Rows `ids` as an f32 (len, cols) tensor.
    pub fn rows(&self, ids: &[u32]) -> Result<Tensor> {
        match self {
            Emb::Dense(w) => {
                let idx = Tensor::new(ids, &Device::Cpu)?;
                Ok(w.index_select(&idx, 0)?.to_dtype(DType::F32)?)
            }
            Emb::Q8(q) => q.rows_f32(ids),
        }
    }
}

pub enum Mat {
    Dense(Tensor),
    #[cfg(unix)]
    MappedF32(MappedF32),
    Q8(Q8),
}

impl Mat {
    pub fn slice_rows(&self, from: usize, n: usize) -> Result<Self> {
        match self {
            Mat::Dense(t) => Ok(Mat::Dense(t.narrow(0, from, n)?.contiguous()?)),
            #[cfg(unix)]
            Mat::MappedF32(m) => Ok(Mat::MappedF32(m.slice_rows(from, n)?)),
            Mat::Q8(_) => bail!("cannot slice rows of Q8_0 matrix"),
        }
    }
}

/// y = x W^T + b with f32 activations. On macOS, memory-mapped Q8_0 and F32
/// matrices call Accelerate's `cblas_sgemm` directly (using a TLS scratch
/// buffer for Q8_0 dequantization), eliminating per-layer weight Tensor
/// allocations and broadcast_add temporaries.
pub struct Lin {
    w: Mat,
    b: Option<Vec<f32>>,
}

impl Lin {
    pub fn from_mat(w: Mat, b: Option<Tensor>) -> Result<Self> {
        let b = match b {
            Some(t) => Some(t.to_dtype(DType::F32)?.contiguous()?.to_vec1::<f32>()?),
            None => None,
        };
        Ok(Self { w, b })
    }

    /// Rows `[from, from + n)` of a shared weight matrix (and optional bias),
    /// e.g. the q, k or v part of a packed in-projection. Zero-copy for MappedF32.
    pub fn rows_mat(w: &Mat, b: Option<&[f32]>, from: usize, n: usize) -> Result<Self> {
        let b = b.map(|slice| slice[from..from + n].to_vec());
        Ok(Self { w: w.slice_rows(from, n)?, b })
    }

    pub fn out_dim(&self) -> Result<usize> {
        Ok(match &self.w {
            Mat::Dense(w) => w.dim(0)?,
            #[cfg(unix)]
            Mat::MappedF32(w) => w.rows,
            Mat::Q8(q) => q.dims().0,
        })
    }

    /// Fast single-row (m = 1) forward directly on flat f32 slices (zero Tensor alloc).
    pub fn forward_vec(&self, x: &[f32], out: &mut [f32]) -> Result<()> {
        let k = x.len();
        #[cfg(target_os = "macos")]
        match &self.w {
            Mat::MappedF32(w) => {
                if w.cols != k || out.len() < w.rows {
                    bail!("forward_vec MappedF32 mismatch: x={k} w=({}, {}) out={}", w.rows, w.cols, out.len());
                }
                sys::sgemv_n(w.rows, k, w.as_f32()?, x, &mut out[..w.rows])?;
                if let Some(b) = &self.b {
                    for (o, &bv) in out[..w.rows].iter_mut().zip(b) {
                        *o += bv;
                    }
                }
                return Ok(());
            }
            Mat::Dense(w) => {
                let (n, wk) = w.dims2()?;
                if wk != k || out.len() < n {
                    bail!("forward_vec Dense mismatch: x={k} w=({n}, {wk}) out={}", out.len());
                }
                if w.dtype() == DType::F32 && w.is_contiguous() {
                    let (st, layout) = w.storage_and_layout();
                    if let Storage::Cpu(cpu) = &*st {
                        let from = layout.start_offset();
                        let ws = &cpu.as_slice::<f32>()?[from..from + n * k];
                        sys::sgemm_nt(1, n, k, x, ws, &mut out[..n])?;
                        if let Some(b) = &self.b {
                            for (o, &bv) in out[..n].iter_mut().zip(b) {
                                *o += bv;
                            }
                        }
                        return Ok(());
                    }
                }
            }
            Mat::Q8(_) => {}
        }
        let xt = Tensor::from_slice(x, (1, k), &Device::Cpu)?;
        let y = self.forward(&xt)?.squeeze(0)?.to_vec1::<f32>()?;
        out[..y.len()].copy_from_slice(&y);
        Ok(())
    }

    /// x: (rows, in) f32 -> (rows, out) f32.
    pub fn forward(&self, x: &Tensor) -> Result<Tensor> {
        #[cfg(target_os = "macos")]
        {
            let x_c = if x.is_contiguous() {
                None
            } else {
                Some(x.contiguous()?)
            };
            let xr = x_c.as_ref().unwrap_or(x);
            let (m, k) = xr.dims2()?;
            let (st, layout) = xr.storage_and_layout();
            if let Storage::Cpu(cpu) = &*st {
                let from = layout.start_offset();
                if let Ok(all_x) = cpu.as_slice::<f32>() {
                    let xs = &all_x[from..from + m * k];
                    match &self.w {
                        Mat::Q8(q) => {
                            let (n, wk) = q.dims();
                            if wk != k {
                                bail!("Lin Q8 dim mismatch: x k={k} w k={wk}");
                            }
                            let mut out = vec![0.0f32; m * n];
                            std::thread_local! {
                                static SCRATCH: std::cell::RefCell<Vec<f32>> = const { std::cell::RefCell::new(Vec::new()) };
                            }
                            SCRATCH.with(|cell| -> Result<()> {
                                let mut buf = cell.borrow_mut();
                                let wn = n * k;
                                if buf.len() < wn {
                                    buf.resize(wn, 0.0);
                                }
                                Q8::dequant_into(q.as_bytes(), &mut buf[..wn]);
                                sys::sgemm_nt(m, n, k, xs, &buf[..wn], &mut out)
                            })?;
                            if let Some(b) = &self.b {
                                for row in out.chunks_exact_mut(n) {
                                    for (o, &bv) in row.iter_mut().zip(b) {
                                        *o += bv;
                                    }
                                }
                            }
                            return Ok(Tensor::from_vec(out, (m, n), &Device::Cpu)?);
                        }
                        Mat::MappedF32(w) => {
                            if w.cols != k {
                                bail!("Lin MappedF32 dim mismatch: x k={k} w k={}", w.cols);
                            }
                            let n = w.rows;
                            let mut out = vec![0.0f32; m * n];
                            sys::sgemm_nt(m, n, k, xs, w.as_f32()?, &mut out)?;
                            if let Some(b) = &self.b {
                                for row in out.chunks_exact_mut(n) {
                                    for (o, &bv) in row.iter_mut().zip(b) {
                                        *o += bv;
                                    }
                                }
                            }
                            return Ok(Tensor::from_vec(out, (m, n), &Device::Cpu)?);
                        }
                        Mat::Dense(_) => {}
                    }
                }
            }
        }
        let y = match &self.w {
            Mat::Dense(w) => x.matmul(&widen(w)?.t()?)?,
            #[cfg(unix)]
            Mat::MappedF32(w) => {
                let wt = Tensor::from_slice(w.as_f32()?, (w.rows, w.cols), &Device::Cpu)?;
                x.matmul(&wt.t()?)?
            }
            Mat::Q8(q) => {
                #[cfg(not(target_os = "macos"))]
                {
                    x.matmul(&q.all_f32()?.t()?)?
                }
                #[cfg(target_os = "macos")]
                {
                    let (n, wk) = q.dims();
                    let mut buf = vec![0f32; n * wk];
                    Q8::dequant_into(q.as_bytes(), &mut buf);
                    let wt = Tensor::from_vec(buf, (n, wk), &Device::Cpu)?;
                    x.matmul(&wt.t()?)?
                }
            }
        };
        Ok(match &self.b {
            Some(b) => {
                let bt = Tensor::from_slice(b, b.len(), &Device::Cpu)?;
                y.broadcast_add(&bt)?
            }
            None => y,
        })
    }
}

pub fn norm(ln: &LayerNorm, x: &Tensor) -> Result<Tensor> {
    Ok(ln.forward(x)?)
}

/// Attention for one sequence: q (H, Tq, D), k and v (H, Tk, D), optional
/// additive mask (Tq, Tk) -> (Tq, H * D).
pub fn attend(q: &Tensor, k: &Tensor, v: &Tensor, mask: Option<&Tensor>) -> Result<Tensor> {
    let (h, tq, d) = q.dims3()?;
    let scale = 1.0 / (d as f64).sqrt();
    let mut s = (q.matmul(&k.t()?)? * scale)?;
    if let Some(m) = mask {
        s = s.broadcast_add(m)?;
    }
    let p = candle_nn::ops::softmax_last_dim(&s)?;
    Ok(p.matmul(v)?.transpose(0, 1)?.reshape((tq, h * d))?)
}

/// (T, H * D) -> (H, T, D), contiguous.
pub fn heads(x: &Tensor, h: usize) -> Result<Tensor> {
    let (t, hd) = x.dims2()?;
    Ok(x.reshape((t, h, hd / h))?.transpose(0, 1)?.contiguous()?)
}

//! Frame decoder of frame_parser.Parser: 2 pre-norm nn.TransformerDecoder
//! layers (ReLU FFN) over closed frame tokens and pointer steps, closed-token
//! head plus a pointer head q(h) . k(mem) / sqrt(d). Decodes one step at a
//! time directly on flat f32 slice caches with zero per-step Tensor
//! allocations or KV concatenations; the result matches the full causal pass.

use anyhow::Result;
use candle_core::{DType, Tensor};
use candle_nn::LayerNorm;

use crate::nn::{norm, Lin, Weights};

const EPS: f64 = 1e-5;
pub const PTR: u32 = 3;

struct LnVec {
    w: Vec<f32>,
    b: Vec<f32>,
    eps: f32,
}

impl LnVec {
    fn load(w: &mut Weights, prefix: &str, eps: f64) -> Result<Self> {
        Ok(Self {
            w: w.f32_vec(&format!("{prefix}.weight"))?,
            b: w.f32_vec(&format!("{prefix}.bias"))?,
            eps: eps as f32,
        })
    }

    fn apply(&self, x: &[f32], out: &mut [f32]) {
        let d = x.len();
        let mean = x.iter().sum::<f32>() / d as f32;
        let var = x.iter().map(|&v| {
            let c = v - mean;
            c * c
        }).sum::<f32>() / d as f32;
        let inv = 1.0 / (var + self.eps).sqrt();
        for i in 0..d {
            out[i] = (x[i] - mean) * inv * self.w[i] + self.b[i];
        }
    }
}

struct Layer {
    sa_qkv: Lin,
    sa_out: Lin,
    ca_q: Lin,
    ca_kv: Lin,
    ca_out: Lin,
    l1: Lin,
    l2: Lin,
    n1: LnVec,
    n2: LnVec,
    n3: LnVec,
    ff: usize,
}

pub struct Decoder {
    tgt: Vec<f32>,
    tpos: Vec<f32>,
    ptr_in: Lin,
    layers: Vec<Layer>,
    enc_norm: LayerNorm,
    dec_norm: LnVec,
    out: Lin,
    q: Lin,
    k: Lin,
    /// Auxiliary BIO head over the encoder memory (frame_parser.BIO tags).
    bio: Lin,
    heads: usize,
    head_dim: usize,
    d: usize,
    fv: usize,
}

/// Per-sentence decoder state: flat f32 encoder memory, attention caches, and
/// reusable step scratch buffers (zero per-step allocations).
pub struct State {
    mem: Tensor,
    mem_vec: Vec<f32>,
    kmem: Vec<f32>, // (S, d)
    cross: Vec<(Vec<f32>, Vec<f32>)>, // per layer K, V of mem, each (S, d)
    selfk: Vec<Vec<f32>>, // per layer flat (step, d)
    selfv: Vec<Vec<f32>>, // per layer flat (step, d)
    s: usize,
    // Reusable single-step scratch buffers.
    h: Vec<f32>,
    xn: Vec<f32>,
    qkv: Vec<f32>,
    q_vec: Vec<f32>,
    attn: Vec<f32>,
    proj: Vec<f32>,
    ff: Vec<f32>,
    scores: Vec<f32>,
}

impl Decoder {
    pub fn load(w: &mut Weights, d: usize, heads: usize, layers: usize) -> Result<Self> {
        let mut ls = Vec::with_capacity(layers);
        for i in 0..layers {
            let p = format!("dec.layers.{i}.");
            let ca_w = w.take_mat(&format!("{p}multihead_attn.in_proj_weight"))?;
            let ca_b = w.f32_vec(&format!("{p}multihead_attn.in_proj_bias"))?;
            let sa_w = w.take_mat(&format!("{p}self_attn.in_proj_weight"))?;
            let sa_b = w.f32(&format!("{p}self_attn.in_proj_bias"))?;
            let l1 = w.lin(&format!("{p}linear1"), true)?;
            let ff = l1.out_dim()?;
            ls.push(Layer {
                sa_qkv: Lin::from_mat(sa_w, Some(sa_b))?,
                sa_out: w.lin(&format!("{p}self_attn.out_proj"), true)?,
                ca_q: Lin::rows_mat(&ca_w, Some(&ca_b), 0, d)?,
                ca_kv: Lin::rows_mat(&ca_w, Some(&ca_b), d, 2 * d)?,
                ca_out: w.lin(&format!("{p}multihead_attn.out_proj"), true)?,
                l1,
                l2: w.lin(&format!("{p}linear2"), true)?,
                n1: LnVec::load(w, &format!("{p}norm1"), EPS)?,
                n2: LnVec::load(w, &format!("{p}norm2"), EPS)?,
                n3: LnVec::load(w, &format!("{p}norm3"), EPS)?,
                ff,
            });
        }
        let (tgt_dims, tgt) = w.f32_flat("tgt.weight")?;
        let (_, tpos) = w.f32_flat("tpos.weight")?;
        let fv = tgt_dims[0];
        Ok(Self {
            tgt,
            tpos,
            ptr_in: w.lin("ptr_in", true)?,
            layers: ls,
            enc_norm: w.ln("enc_norm", true, EPS)?,
            dec_norm: LnVec::load(w, "dec_norm", EPS)?,
            out: w.lin("out", true)?,
            q: w.lin("q", true)?,
            k: w.lin("k", true)?,
            bio: w.lin("bio", true)?,
            heads,
            head_dim: d / heads,
            d,
            fv,
        })
    }

    pub fn fv(&self) -> usize {
        self.fv
    }

    /// hidden: encoder output (S, d) before enc_norm.
    pub fn start(&self, hidden: &Tensor) -> Result<State> {
        let mem = norm(&self.enc_norm, hidden)?.contiguous()?;
        let s = mem.dim(0)?;
        let d = self.d;
        let mem_vec = mem.flatten_all()?.to_vec1::<f32>()?;
        let kmem = self.k.forward(&mem)?.contiguous()?.flatten_all()?.to_vec1::<f32>()?;
        let mut cross = Vec::with_capacity(self.layers.len());
        let mut max_ff = 0usize;
        for l in &self.layers {
            max_ff = max_ff.max(l.ff);
            let kv = l.ca_kv.forward(&mem)?.contiguous()?.flatten_all()?.to_vec1::<f32>()?;
            let mut ck = Vec::with_capacity(s * d);
            let mut cv = Vec::with_capacity(s * d);
            for row in kv.chunks_exact(2 * d) {
                ck.extend_from_slice(&row[..d]);
                cv.extend_from_slice(&row[d..]);
            }
            cross.push((ck, cv));
        }
        let n_layers = self.layers.len();
        Ok(State {
            mem,
            mem_vec,
            kmem,
            cross,
            selfk: (0..n_layers).map(|_| Vec::with_capacity(48 * d)).collect(),
            selfv: (0..n_layers).map(|_| Vec::with_capacity(48 * d)).collect(),
            s,
            h: vec![0.0; d],
            xn: vec![0.0; d],
            qkv: vec![0.0; 3 * d],
            q_vec: vec![0.0; d],
            attn: vec![0.0; d],
            proj: vec![0.0; d],
            ff: vec![0.0; max_ff],
            scores: vec![0.0; s.max(64)],
        })
    }

    /// BIO logits per source piece, (S, 39) row-major.
    pub fn bio(&self, st: &State) -> Result<Vec<Vec<f32>>> {
        Ok(self.bio.forward(&st.mem)?.to_dtype(DType::F32)?.to_vec2::<f32>()?)
    }

    /// Feed combined id `y` at step `t` (BOS at t = 0); returns raw logits
    /// over fv closed tokens followed by S pointer positions.
    pub fn step(&self, st: &mut State, y: u32, t: usize) -> Result<Vec<f32>> {
        let d = self.d;
        let hd = self.head_dim;
        let h_cnt = self.heads;
        let scale = 1.0 / (hd as f32).sqrt();
        let fv = self.fv as u32;
        let is_ptr = y >= fv;
        let tok = if is_ptr { PTR } else { y } as usize;

        st.h.copy_from_slice(&self.tgt[tok * d..(tok + 1) * d]);
        if is_ptr {
            let p = (y - fv) as usize;
            self.ptr_in.forward_vec(&st.mem_vec[p * d..(p + 1) * d], &mut st.proj)?;
            for (h, &v) in st.h.iter_mut().zip(&st.proj) {
                *h += v;
            }
        }
        let tp = &self.tpos[t * d..(t + 1) * d];
        for (h, &v) in st.h.iter_mut().zip(tp) {
            *h += v;
        }

        for (i, l) in self.layers.iter().enumerate() {
            // Self-attention (query length 1 over cached 0..=t).
            l.n1.apply(&st.h, &mut st.xn);
            l.sa_qkv.forward_vec(&st.xn, &mut st.qkv)?;
            st.selfk[i].extend_from_slice(&st.qkv[d..2 * d]);
            st.selfv[i].extend_from_slice(&st.qkv[2 * d..3 * d]);
            let tk = t + 1;
            attend_1q(
                &st.qkv[..d],
                &st.selfk[i],
                &st.selfv[i],
                tk,
                h_cnt,
                hd,
                scale,
                &mut st.scores[..tk],
                &mut st.attn,
            );
            l.sa_out.forward_vec(&st.attn, &mut st.proj)?;
            for (h, &v) in st.h.iter_mut().zip(&st.proj) {
                *h += v;
            }

            // Cross-attention (query length 1 over encoder memory 0..s).
            l.n2.apply(&st.h, &mut st.xn);
            l.ca_q.forward_vec(&st.xn, &mut st.q_vec)?;
            let (ck, cv) = &st.cross[i];
            let s = st.s;
            attend_1q(
                &st.q_vec,
                ck,
                cv,
                s,
                h_cnt,
                hd,
                scale,
                &mut st.scores[..s],
                &mut st.attn,
            );
            l.ca_out.forward_vec(&st.attn, &mut st.proj)?;
            for (h, &v) in st.h.iter_mut().zip(&st.proj) {
                *h += v;
            }

            // ReLU FFN.
            l.n3.apply(&st.h, &mut st.xn);
            l.l1.forward_vec(&st.xn, &mut st.ff[..l.ff])?;
            for v in &mut st.ff[..l.ff] {
                if *v < 0.0 {
                    *v = 0.0;
                }
            }
            l.l2.forward_vec(&st.ff[..l.ff], &mut st.proj)?;
            for (h, &v) in st.h.iter_mut().zip(&st.proj) {
                *h += v;
            }
        }

        self.dec_norm.apply(&st.h, &mut st.xn);
        let mut v = vec![0.0f32; self.fv + st.s];
        self.out.forward_vec(&st.xn, &mut v[..self.fv])?;
        self.q.forward_vec(&st.xn, &mut st.q_vec)?;
        let ptr_scale = 1.0 / (d as f32).sqrt();
        for pos in 0..st.s {
            let km = &st.kmem[pos * d..(pos + 1) * d];
            let mut dot = 0.0f32;
            for (&a, &b) in st.q_vec.iter().zip(km) {
                dot += a * b;
            }
            v[self.fv + pos] = dot * ptr_scale;
        }
        v[self.fv] = -1e9; // BOS is never a span end
        debug_assert_eq!(v.len(), self.fv + st.s);
        Ok(v)
    }
}

/// Multi-head attention for a single query vector `q (H*D)` over `tk` keys and
/// values laid out row-major as `(tk, H*D)`.
#[allow(clippy::too_many_arguments)]
fn attend_1q(
    q: &[f32],
    k: &[f32],
    v: &[f32],
    tk: usize,
    heads: usize,
    hd: usize,
    scale: f32,
    scores: &mut [f32],
    out: &mut [f32],
) {
    let d = heads * hd;
    for h in 0..heads {
        let off = h * hd;
        let qh = &q[off..off + hd];
        let mut mx = f32::NEG_INFINITY;
        for (j, sc) in scores.iter_mut().enumerate().take(tk) {
            let kh = &k[j * d + off..j * d + off + hd];
            let mut dot = 0.0f32;
            for (&a, &b) in qh.iter().zip(kh) {
                dot += a * b;
            }
            let s = dot * scale;
            *sc = s;
            if s > mx {
                mx = s;
            }
        }
        let mut sum = 0.0f32;
        for sc in scores.iter_mut().take(tk) {
            let e = (*sc - mx).exp();
            *sc = e;
            sum += e;
        }
        let inv = 1.0 / sum;
        let oh = &mut out[off..off + hd];
        oh.fill(0.0);
        for (j, &sc) in scores.iter().enumerate().take(tk) {
            let p = sc * inv;
            let vh = &v[j * d + off..j * d + off + hd];
            for (o, &vv) in oh.iter_mut().zip(vh) {
                *o += p * vv;
            }
        }
    }
}

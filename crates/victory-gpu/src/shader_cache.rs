//! Translated shaders kept on disk (decision 0003): under the configured
//! cache folder, keyed by the container's content and by the translator
//! (the BLAKE3 of its sources) and its settings, so a changed translator
//! never serves an old translation. Entries go through
//! victory-pipeline's content-addressed cache, which writes them
//! atomically; an entry that does not read back is translated again.
//! The entry is our own encoding of [HostShader]: a field added to it
//! must be added to encode and decode too, and [FORMAT] raised.

use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use victory_pipeline::{Cache, Converter};
use victory_shader::emit::{HostShader, StaticSampler, UserData};
use victory_shader::resource::RootIndexedView;
use victory_shader::{HwStage, RootType};

/// The form of an entry. This file is not part of the translator's
/// fingerprint (build.rs), so a change to encode or decode that old
/// entries do not read back right must raise it.
#[allow(dead_code)]
pub(crate) const FORMAT: u32 = 2;

static CACHE: OnceLock<Cache> = OnceLock::new();
static HITS: AtomicU64 = AtomicU64::new(0);
static MISSES: AtomicU64 = AtomicU64::new(0);

#[allow(dead_code)]
const MAGIC_VSH1: &[u8; 4] = b"VSH1";
#[allow(dead_code)]
const MAGIC_VSH2: &[u8; 4] = b"VSH2";

/// Keeps translated shaders in dir from now on.
pub fn use_shader_cache(dir: PathBuf) {
    #[cfg(windows)]
    crate::pipeline::samplers::use_folder(dir.with_file_name("pipelines"));
    match Cache::open(dir) {
        Ok(cache) => {
            let _ = CACHE.set(cache);
        }
        Err(e) => tracing::warn!(error = %e, "no shader cache"),
    }
}

/// What this build translates shaders with: the hash of the translator's
/// sources and the entry form. A cache made under another one holds nothing
/// this build reads (every key differs), so play mode clears it at the start.
pub fn translator_id() -> String {
    format!("{} {FORMAT}", env!("VICTORY_TRANSLATOR"))
}

/// Shaders found in the cache and translated since the start.
pub(crate) fn counts() -> (u64, u64) {
    (HITS.load(Ordering::Relaxed), MISSES.load(Ordering::Relaxed))
}

/// What identifies a translation beside its container: the translator
/// (the BLAKE3 of its sources, uild.rs), the settings it runs with, and
/// what it was told of the host. Not our executable: a rebuild of anything
/// else used to translate every shader again.
fn build() -> [u8; 32] {
    // The view heap's null slot differs by host GPU: a translation cached
    // without the clamp must not be served (host_settings below).
    crate::descriptor::host::probe_view_limit();
    static FIXED: OnceLock<Vec<u8>> = OnceLock::new();
    let fixed = FIXED.get_or_init(|| {
        let limit = victory_shader::emit::loop_limit();
        if limit != victory_shader::emit::DEFAULT_LOOP_LIMIT {
            tracing::warn!(
                limit,
                "VICTORY_SHADER_LOOP_LIMIT: translated loops stop sooner"
            );
        }
        let mut bytes = env!("VICTORY_TRANSLATOR").as_bytes().to_vec();
        bytes.extend_from_slice(&FORMAT.to_le_bytes());
        bytes.extend_from_slice(&limit.to_le_bytes());
        // Which group barriers wait is part of the translation too.
        bytes.push(victory_shader::emit::group_sync());
        // So are the switches that pick the form of a wave64 program:
        // without them here a run with VICTORY_WAVE_WIDE=0 was
        // served the translations an earlier run of the same
        // executable had cached with the switch unset.
        for name in [
            "VICTORY_WAVE_WIDE",
            "VICTORY_WAVE_DEEP_SKIPS",
            "VICTORY_WAVE_OWN_BITS",
            "VICTORY_WAVE_LOCAL",
            "VICTORY_F16_NEAREST",
            "VICTORY_FILTER_3D",
            "VICTORY_HELPER_OWN",
            "VICTORY_FIRSTLANE_OWN",
            "VICTORY_FIRST_HALF",
            "VICTORY_STRICT_JOINS",
            "VICTORY_MESH_OUTPUT_STRICT",
            "VICTORY_BVH_FENCES",
            "VICTORY_BVH_BOUNDS",
            "VICTORY_LDS_LOOP_ATOMICS",
            "VICTORY_LDS_BOUNDS",
            // The water's two switches pick the form too: a cache made with
            // them otherwise served its translations to a run without, and
            // the other way.
            "VICTORY_LOOPS_WAVE",
            "VICTORY_LDS_FIRST_INIT",
        ] {
            bytes.extend_from_slice(name.as_bytes());
            bytes.push(b'=');
            if let Some(value) = std::env::var_os(name) {
                bytes.extend_from_slice(value.as_encoded_bytes());
            }
            bytes.push(0);
        }
        // So is whether pixel programs keep the console's early depth test
        // (VICTORY_EARLY_DEPTH=1): only while it is on, so that the
        // translations cached without it are still served without it.
        if victory_shader::emit::early_depth() {
            tracing::info!(
                "VICTORY_EARLY_DEPTH=1: pixel programs whose console code tests depth before them get the host's early depth-stencil test"
            );
            bytes.extend_from_slice(b"VICTORY_EARLY_DEPTH=1");
            bytes.push(0);
        }
        // And which clean-up passes ran over the translated code.
        bytes.extend_from_slice(&victory_shader::emit::shader_opt().to_le_bytes());
        bytes
    });
    let mut hash = blake3::Hasher::new();
    hash.update(fixed);
    for value in victory_shader::emit::host_settings() {
        hash.update(&value.to_le_bytes());
    }
    *hash.finalize().as_bytes()
}

/// What tells one set of translations from another ([build]).
pub(crate) fn translation() -> [u8; 32] {
    build()
}

/// Puts the translation of container into the cache before any title asks
/// for it (victory shaders): whether it was there already, or why it does
/// not translate. The host is opened first, as a run does: what the card
/// can do decides the form of some programs.
pub fn precompile(container: &[u8]) -> Result<bool, String> {
    let _ = crate::host::host();
    let misses = MISSES.load(Ordering::Relaxed);
    host_shader(container)?;
    // (Counts other threads' misses too: the caller only adds them up.)
    Ok(MISSES.load(Ordering::Relaxed) == misses)
}

/// The translation of a console shader container, from the cache when
/// there is one.
pub(crate) fn host_shader(container: &[u8]) -> Result<HostShader, String> {
    let translate = |c: &[u8]| victory_shader::emit::translate(c).map_err(|e| e.to_string());
    let shader = match CACHE.get() {
        Some(cache) => cached(cache, &build(), container, translate),
        None => translate(container),
    }?;
    // Its static samplers into the list every process makes them from.
    #[cfg(windows)]
    crate::pipeline::samplers::know(&shader.static_samplers);
    Ok(shader)
}

/// The cache entry's converter: the build and the container in, the
/// encoded translation out.
/// An tells a miss from a hit.
struct Translate<F> {
    translate: F,
    ran: AtomicBool,
}

impl<F: Fn(&[u8]) -> Result<HostShader, String> + Send + Sync> Converter for Translate<F> {
    fn id(&self) -> &'static str {
        "shader.dxil"
    }
    fn version(&self) -> u32 {
        // The build fingerprint in the input does the versioning.
        1
    }
    fn convert(&self, input: &[u8]) -> anyhow::Result<Vec<u8>> {
        self.ran.store(true, Ordering::Relaxed);
        let shader = (self.translate)(&input[32..]).map_err(anyhow::Error::msg)?;
        Ok(encode(&shader))
    }
}

fn cached(
    cache: &Cache,
    build: &[u8; 32],
    container: &[u8],
    translate: impl Fn(&[u8]) -> Result<HostShader, String> + Send + Sync,
) -> Result<HostShader, String> {
    let input = [&build[..], container].concat();
    let converter = Translate {
        translate,
        ran: AtomicBool::new(false),
    };
    for _ in 0..2 {
        let path = cache
            .get_or_convert(&converter, &input)
            .map_err(|e| format!("{e:#}"))?;
        if let Some(shader) = std::fs::read(&path).ok().and_then(|b| decode(&b)) {
            let (counter, what) = if converter.ran.load(Ordering::Relaxed) {
                (&MISSES, "translated and cached")
            } else {
                (&HITS, "from the cache")
            };
            counter.fetch_add(1, Ordering::Relaxed);
            tracing::debug!(path = %path.display(), "shader {what}");
            return Ok(shader);
        }
        tracing::debug!(path = %path.display(), "unreadable shader cache entry; translating again");
        let _ = std::fs::remove_file(&path);
    }
    MISSES.fetch_add(1, Ordering::Relaxed);
    (converter.translate)(container)
}

const STAGES: [HwStage; 8] = [
    HwStage::Ls,
    HwStage::Hs,
    HwStage::Es,
    HwStage::Gs,
    HwStage::Vs,
    HwStage::Ps,
    HwStage::Ms,
    HwStage::Cs,
];

fn root_code(r: RootType) -> u32 {
    match r {
        RootType::Constants => 0,
        RootType::Descriptor => 1,
        RootType::Table => 2,
        RootType::ImmediateSampler => 3,
        RootType::ResourceHeap => 4,
        RootType::SamplerHeap => 5,
        RootType::Other(x) => 6 + x,
    }
}

fn root_type(code: u32) -> RootType {
    match code {
        0 => RootType::Constants,
        1 => RootType::Descriptor,
        2 => RootType::Table,
        3 => RootType::ImmediateSampler,
        4 => RootType::ResourceHeap,
        5 => RootType::SamplerHeap,
        x => RootType::Other(x - 6),
    }
}

/// The size of the uncompressed VSH2 payload (what is compressed): the body
/// of a VSH1 entry and the ray queries' record after it.
fn payload_len(s: &HostShader) -> usize {
    36 + s.dxil.len()
        + 16 * s.user_data.len()
        + 16 * s.samplers.len()
        + 40 * s.static_samplers.len()
        + s.root_cbvs.len()
        + s.root_srvs.len()
        + s.root_uavs.len()
        + 20 * s.root_indexed_views.len()
        + 24 + s.ray_queries.first_skip.as_ref().map_or(0, String::len)
}

/// The exact size of a VSH1 entry (what the older builds wrote): the magic,
/// nine fixed words, the byte payloads and the records.
#[cfg(test)]
fn vsh1_len(s: &HostShader) -> usize {
    40 + s.dxil.len()
        + 16 * s.user_data.len()
        + 16 * s.samplers.len()
        + 40 * s.static_samplers.len()
        + s.root_cbvs.len()
        + s.root_srvs.len()
        + s.root_uavs.len()
        + 20 * s.root_indexed_views.len()
}

/// Little-endian words and length-prefixed lists.
fn encode(s: &HostShader) -> Vec<u8> {
    // The payload is what is compressed: the body of a VSH1 entry (what
    // older builds wrote) and the ray queries' record after it.
    let mut out = Vec::with_capacity(payload_len(s));
    let word = |out: &mut Vec<u8>, v: u32| out.extend(v.to_le_bytes());
    let stage = STAGES.iter().position(|&x| x == s.stage).unwrap_or(0) as u32;
    word(&mut out, stage);
    word(&mut out, s.dxil.len() as u32);
    out.extend(&s.dxil);
    word(&mut out, s.user_data.len() as u32);
    for u in &s.user_data {
        for v in [u.index, u32::from(u.slot), root_code(u.root), u.dword] {
            word(&mut out, v);
        }
    }
    word(&mut out, s.samplers.len() as u32);
    for sampler in &s.samplers {
        for &v in sampler {
            word(&mut out, v);
        }
    }
    word(&mut out, s.static_samplers.len() as u32);
    for t in &s.static_samplers {
        let [u, v, w] = t.address;
        let words = [
            t.filter,
            u,
            v,
            w,
            t.mip_lod_bias.to_bits(),
            t.max_anisotropy,
            t.comparison,
            t.border,
            t.min_lod.to_bits(),
            t.max_lod.to_bits(),
        ];
        for v in words {
            word(&mut out, v);
        }
    }
    for slots in [&s.root_cbvs, &s.root_srvs, &s.root_uavs] {
        word(&mut out, slots.len() as u32);
        out.extend(slots);
    }
    word(&mut out, s.root_indexed_views.len() as u32);
    for view in &s.root_indexed_views {
        for value in [
            u32::from(view.table_slot),
            u32::from(view.constant_slot),
            view.constant_dword,
            view.byte_offset,
            u32::from(view.shift),
        ] {
            word(&mut out, value);
        }
    }

    // The ray queries (VSH2 only; a VSH1 entry has no record of them).
    word(&mut out, u32::from(s.ray_queries.bvh_miss));
    word(&mut out, u32::from(s.ray_queries.found[0]));
    word(&mut out, u32::from(s.ray_queries.found[1]));
    word(&mut out, u32::from(s.ray_queries.lifted[0]));
    word(&mut out, u32::from(s.ray_queries.lifted[1]));
    let why = s.ray_queries.first_skip.as_deref().unwrap_or("");
    word(&mut out, why.len() as u32);
    out.extend(why.as_bytes());

    // VSH2: the magic, the flags, the size of the payload and the payload
    // itself, compressed with zlib level 1 (fast).
    let packed = crate::zlib::compress(&out);
    let compressed = packed.is_some();
    let stored = packed.as_deref().unwrap_or(&out);
    let mut entry = Vec::with_capacity(12 + stored.len());
    entry.extend_from_slice(MAGIC_VSH2);
    entry.extend(u32::from(compressed).to_le_bytes());
    entry.extend((out.len() as u32).to_le_bytes());
    if compressed {
        entry.extend((stored.len() as u32).to_le_bytes());
    }
    entry.extend(stored);
    entry
}

fn decode(bytes: &[u8]) -> Option<HostShader> {
    struct Reader<'a>(&'a [u8]);
    impl<'a> Reader<'a> {
        fn take(&mut self, n: usize) -> Option<&'a [u8]> {
            let (head, rest) = self.0.split_at_checked(n)?;
            self.0 = rest;
            Some(head)
        }
        fn word(&mut self) -> Option<u32> {
            Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
        }
        fn list(&mut self) -> Option<Vec<u8>> {
            let n = self.word()? as usize;
            Some(self.take(n)?.to_vec())
        }
    }
    let mut r = Reader(bytes);
    let magic = r.take(4)?;

    // VSH1 is the uncompressed entry of the older builds (no ray queries);
    // VSH2 is the compressed one.
    let (is_vsh2, payload): (bool, std::borrow::Cow<'_, [u8]>) = if magic == MAGIC_VSH1 {
        (false, std::borrow::Cow::Borrowed(r.0))
    } else if magic == MAGIC_VSH2 {
        let flags = r.word()?;
        if flags & !1 != 0 {
            return None; // an unknown form
        }
        let raw_len = r.word()? as usize;
        let stored = if flags & 1 != 0 {
            let n = r.word()? as usize;
            r.take(n)?
        } else {
            r.0
        };
        if !r.0.is_empty() {
            return None; // trailing bytes: not this entry
        }
        let payload = if flags & 1 != 0 {
            std::borrow::Cow::Owned(crate::zlib::decompress(stored, raw_len)?)
        } else {
            std::borrow::Cow::Borrowed(stored)
        };
        if payload.len() != raw_len {
            return None;
        }
        (true, payload)
    } else {
        return None;
    };

    // Parse the payload
    let mut r = Reader(&payload);
    let stage = *STAGES.get(r.word()? as usize)?;
    let dxil = r.list()?;
    let n = r.word()? as usize;
    let mut user_data = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        user_data.push(UserData {
            index: r.word()?,
            slot: u8::try_from(r.word()?).ok()?,
            root: root_type(r.word()?),
            dword: r.word()?,
        });
    }
    let n = r.word()? as usize;
    let mut samplers = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        samplers.push([r.word()?, r.word()?, r.word()?, r.word()?]);
    }
    let n = r.word()? as usize;
    let mut static_samplers = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        static_samplers.push(StaticSampler {
            filter: r.word()?,
            address: [r.word()?, r.word()?, r.word()?],
            mip_lod_bias: f32::from_bits(r.word()?),
            max_anisotropy: r.word()?,
            comparison: r.word()?,
            border: r.word()?,
            min_lod: f32::from_bits(r.word()?),
            max_lod: f32::from_bits(r.word()?),
        });
    }
    let root_cbvs = r.list()?;
    let root_srvs = r.list()?;
    let root_uavs = r.list()?;
    let n = r.word()? as usize;
    let mut root_indexed_views = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        root_indexed_views.push(RootIndexedView {
            table_slot: u8::try_from(r.word()?).ok()?,
            constant_slot: u8::try_from(r.word()?).ok()?,
            constant_dword: r.word()?,
            byte_offset: r.word()?,
            shift: u8::try_from(r.word()?).ok().filter(|&s| s < 32)?,
        });
    }
    let mut ray_queries = victory_shader::emit::RayQueries::default();
    if is_vsh2 {
        let bvh_miss = r.word()? != 0;
        let found0 = r.word()? as u16;
        let found1 = r.word()? as u16;
        let lifted0 = r.word()? as u16;
        let lifted1 = r.word()? as u16;
        let why_bytes = r.list()?;
        ray_queries.bvh_miss = bvh_miss;
        ray_queries.found = [found0, found1];
        ray_queries.lifted = [lifted0, lifted1];
        if !why_bytes.is_empty() {
            ray_queries.first_skip = Some(String::from_utf8(why_bytes).ok()?);
        }
    }
    r.0.is_empty().then_some(HostShader {
        stage,
        dxil,
        user_data,
        samplers,
        static_samplers,
        root_cbvs,
        root_srvs,
        root_uavs,
        root_indexed_views,
        ray_queries,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shader() -> HostShader {
        HostShader {
            ray_queries: Default::default(),
            stage: HwStage::Ps,
            dxil: b"DXBC and the rest".to_vec(),
            user_data: vec![UserData {
                index: 8,
                slot: 1,
                root: RootType::Table,
                dword: 0,
            }],
            samplers: vec![[0x400, 0xc0_0000, 0x18f0_0000, 0]],
            static_samplers: vec![StaticSampler::from_words([
                0x400,
                0xc0_0000,
                0x18f0_0000,
                0,
            ])],
            root_cbvs: vec![2],
            root_srvs: vec![0, 3],
            root_uavs: vec![1],
            root_indexed_views: vec![RootIndexedView {
                table_slot: 1,
                constant_slot: 2,
                constant_dword: 3,
                byte_offset: 32,
                shift: 5,
            }],
        }
    }

    #[test]
    fn translations_come_back_from_the_cache() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path()).unwrap();
        let build = [7u8; 32];
        let container = b"a console container".as_slice();
        let runs = AtomicU64::new(0);
        let translate = |_: &[u8]| {
            runs.fetch_add(1, Ordering::Relaxed);
            Ok(shader())
        };
        assert_eq!(cached(&cache, &build, container, translate), Ok(shader()));
        assert_eq!(cached(&cache, &build, container, translate), Ok(shader()));
        assert_eq!(runs.load(Ordering::Relaxed), 1, "the second came from disk");

        // Another build translates again.
        assert_eq!(cached(&cache, &[8; 32], container, translate), Ok(shader()));
        assert_eq!(runs.load(Ordering::Relaxed), 2);

        // A damaged entry is a miss, translated and stored again.
        for e in walk(dir.path()) {
            std::fs::write(e, b"VSH1 broken").unwrap();
        }
        assert_eq!(cached(&cache, &build, container, translate), Ok(shader()));
        assert_eq!(runs.load(Ordering::Relaxed), 3);
        assert_eq!(cached(&cache, &build, container, translate), Ok(shader()));
        assert_eq!(runs.load(Ordering::Relaxed), 3);

        // Failures are not stored.
        let fail = |_: &[u8]| Err::<HostShader, _>("unsupported".to_owned());
        assert!(cached(&cache, &build, b"other", fail).is_err());
    }

    fn walk(dir: &std::path::Path) -> Vec<PathBuf> {
        let mut files = Vec::new();
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            if e.path().is_dir() {
                files.extend(walk(&e.path()));
            } else {
                files.push(e.path());
            }
        }
        files
    }

    #[test]
    fn entries_round_trip_and_reject_damage() {
        let bytes = encode(&shader());
        assert_eq!(decode(&bytes), Some(shader()));
        assert_eq!(decode(&bytes[..bytes.len() - 1]), None);
        assert_eq!(decode(&[bytes.as_slice(), &[0]].concat()), None);
        assert_eq!(decode(b"VSH0"), None);
        assert_eq!(decode(b""), None);
    }

    #[test]
    fn a_program_with_ray_queries_comes_back_with_them_and_one_without_as_before() {
        let plain = shader();
        assert_eq!(decode(&encode(&plain)).expect("decoded").ray_queries, Default::default());
        let mut lifted = shader();
        lifted.ray_queries = victory_shader::emit::RayQueries {
            bvh_miss: true,
            found: [3, 1],
            lifted: [2, 0],
            first_skip: Some("bvh32: orphan inner/unpaired bvh32".to_owned()),
        };
        let bytes = encode(&lifted);
        let back = decode(&bytes).expect("decoded");
        assert_eq!(back.ray_queries, lifted.ray_queries);
        assert!(decode(&bytes[..bytes.len() - 1]).is_none(), "a cut record is no entry");
    }

    #[test]
    fn vsh1_entries_still_decode() {
        // A VSH1 entry of an older build: no ray queries, no compression.
        let mut vsh1 = MAGIC_VSH1.to_vec();
        let word = |out: &mut Vec<u8>, v: u32| out.extend(v.to_le_bytes());
        word(&mut vsh1, 5); // Ps
        let dxil = b"DXBC test";
        word(&mut vsh1, dxil.len() as u32);
        vsh1.extend(dxil);
        word(&mut vsh1, 0); // user_data
        word(&mut vsh1, 0); // samplers
        word(&mut vsh1, 0); // static_samplers
        word(&mut vsh1, 0); // root_cbvs
        word(&mut vsh1, 0); // root_srvs
        word(&mut vsh1, 0); // root_uavs
        word(&mut vsh1, 0); // root_indexed_views
        let decoded = decode(&vsh1).expect("VSH1 decodes");
        assert_eq!(decoded.ray_queries, Default::default());
        assert_eq!(decoded.stage, HwStage::Ps);
        assert_eq!(decoded.dxil, b"DXBC test");
        // The magic, the stage, the DXIL's length and the DXIL, then seven
        // counts (the lists and the views) of one word each.
        assert_eq!(vsh1.len(), 4 + 4 + 4 + 9 + 7 * 4);
        // A cut VSH1 entry is not read.
        assert!(decode(&vsh1[..vsh1.len() - 1]).is_none());
    }

    #[test]
    fn a_compressible_entry_is_smaller_on_disk() {
        let mut big = shader();
        big.dxil = vec![0x5au8; 64 << 10];
        let bytes = encode(&big);
        assert!(bytes.len() < payload_len(&big), "{} vs {}", bytes.len(), payload_len(&big));
        assert_eq!(decode(&bytes), Some(big));
    }
}

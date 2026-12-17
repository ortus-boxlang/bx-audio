//! The bridge to MatchBox: reading arguments, building results and native objects, and raising errors with the exception types of the
//! JVM backend. Everything that touches the plugin ABI lives here; the audio code works on plain Rust values.

use crate::buffer::AudioBuffer;
use crate::error::{AudioError, INVALID_ARGUMENT, Result};
use crate::jfmt::d;
use matchbox_plugin_sdk::*;
use std::ffi::c_void;
use std::sync::{Arc, Mutex, OnceLock};

/// The capability tables, asked for once at initialization
pub struct Apis {
    /// Kinds and booleans
    pub types: &'static TypesV1,
    /// Arrays and structs
    pub collections: &'static CollectionsV1,
    /// Binary values
    pub bytes: &'static BytesV1,
    /// Whole numbers
    pub integers: &'static IntegersV1,
    /// Typed errors
    pub errors: &'static ErrorsV1,
    /// Ordered structs
    pub structs: &'static StructsV1,
    /// expandPath
    pub paths: &'static PathsV1,
    /// Module settings, when the host offers them
    pub settings: Option<&'static SettingsV1>,
}

// The tables are immutable host statics, valid for the life of the process
unsafe impl Send for Apis {}
unsafe impl Sync for Apis {}

/// The tables, set by `matchbox_plugin_init_v1`
pub static APIS: OnceLock<Apis> = OnceLock::new();

fn apis() -> &'static Apis {
    APIS.get()
        .expect("bx-audio native plugin used before initialization")
}

/// The one native object kind of this plugin: the payload is an [`Object`]
pub const OBJECT_KIND: &str = "bxaudio.object.v1";

/// A native object of the module
#[derive(Clone)]
pub enum Object {
    /// An audio buffer
    Buffer(Arc<AudioBuffer>),
    /// A real time mixer
    Mixer(Arc<crate::mixer::Mixer>),
    /// A sound playing on a mixer
    Playback(Arc<crate::mixer::Playback>),
    /// A multi track timeline
    Timeline(Arc<Mutex<crate::timeline::Timeline>>),
    /// An instrument made from recordings
    Sampler(Arc<crate::sampler::Sampler>),
    /// A curve or an LFO
    Curve(Arc<crate::curve::Curve>),
}

impl Object {
    fn type_name(&self) -> &'static str {
        match self {
            Object::Buffer(_) => "AudioBuffer",
            Object::Mixer(_) => "Mixer",
            Object::Playback(_) => "Playback",
            Object::Timeline(_) => "Timeline",
            Object::Sampler(_) => "Sampler",
            Object::Curve(_) => "Curve",
        }
    }
}

/// A BoxLang value as plain Rust data
#[derive(Clone)]
pub enum V {
    /// null
    Null,
    /// A boolean
    Bool(bool),
    /// A decimal number
    Num(f64),
    /// A whole number
    Int(i64),
    /// A string
    Str(String),
    /// An array
    Arr(Vec<V>),
    /// A struct, keys in order
    Map(Vec<(String, V)>),
    /// Binary data
    Bin(Vec<u8>),
    /// A native object of this module
    Obj(Object),
    /// Something else: a function, a date, a query, another module's object
    Other,
}

impl V {
    /// A string value
    pub fn s(text: impl Into<String>) -> V {
        V::Str(text.into())
    }

    /// An ordered struct from pairs
    pub fn map<const N: usize>(pairs: [(&str, V); N]) -> V {
        V::Map(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
    }

    /// A buffer object
    pub fn buffer(buffer: AudioBuffer) -> V {
        V::Obj(Object::Buffer(Arc::new(buffer)))
    }

    /// Look up a struct key, ignoring case
    pub fn get(&self, key: &str) -> Option<&V> {
        match self {
            V::Map(pairs) => pairs
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, v)| v),
            _ => None,
        }
    }

    /// The value as a number, if it is one (or a numeric string)
    pub fn as_num(&self) -> Option<f64> {
        match self {
            V::Num(n) => Some(*n),
            V::Int(i) => Some(*i as f64),
            V::Str(s) => crate::synth::parse_java_double(s),
            _ => None,
        }
    }

    /// The value as a boolean, the way BoxLang casts
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            V::Bool(b) => Some(*b),
            V::Num(n) => Some(*n != 0.0),
            V::Int(i) => Some(*i != 0),
            V::Str(s) => match s.trim().to_lowercase().as_str() {
                "true" | "yes" => Some(true),
                "false" | "no" => Some(false),
                other => crate::synth::parse_java_double(other).map(|n| n != 0.0),
            },
            _ => None,
        }
    }

    /// The value as text, the way BoxLang casts simple values
    pub fn as_text(&self) -> Option<String> {
        match self {
            V::Str(s) => Some(s.clone()),
            V::Num(n) => Some(number_text(*n)),
            V::Int(i) => Some(i.to_string()),
            V::Bool(b) => Some(b.to_string()),
            _ => None,
        }
    }

    /// The value is null
    pub fn is_null(&self) -> bool {
        matches!(self, V::Null)
    }

    /// What kind of value it is, for messages
    pub fn describe(&self) -> String {
        match self {
            V::Null => "null".into(),
            V::Bool(_) => "Boolean".into(),
            // the simple class names the JVM reports
            V::Num(_) => "Double".into(),
            V::Int(_) => "Integer".into(),
            V::Str(_) => "String".into(),
            V::Arr(_) => "Array".into(),
            V::Map(_) => "Struct".into(),
            V::Bin(_) => "byte[]".into(),
            V::Obj(o) => o.type_name().into(),
            V::Other => "Object".into(),
        }
    }
}

/// How BoxLang shows a number as text: whole numbers without a decimal point
pub fn number_text(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else {
        d(n)
    }
}

/// The arguments of one call, read on demand
pub struct Args<'a> {
    call: &'a Call<'a>,
    len: usize,
}

impl<'a> Args<'a> {
    /// The number of declared arguments
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether there are none
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn raw(&self, i: usize) -> Result<Value> {
        self.call
            .argument(i)
            .map_err(|e| AudioError::new(INVALID_ARGUMENT, e))
    }

    fn kind(&self, value: Value) -> Result<Kind> {
        self.call
            .kind(apis().types, value)
            .map_err(|e| AudioError::new(INVALID_ARGUMENT, e))
    }

    /// The argument is null or missing
    pub fn is_null(&self, i: usize) -> bool {
        i >= self.len || matches!(self.raw(i).and_then(|v| self.kind(v)), Ok(Kind::Null))
    }

    /// The argument is a BoxLang function (closure or lambda), or something else that is not data
    pub fn is_other(&self, i: usize) -> bool {
        i < self.len && matches!(self.raw(i).and_then(|v| self.kind(v)), Ok(Kind::Other))
    }

    /// The argument, converted to plain data
    pub fn value(&self, i: usize) -> Result<V> {
        if i >= self.len {
            return Ok(V::Null);
        }
        let raw = self.raw(i)?;
        self.convert(raw, 0)
    }

    fn convert(&self, value: Value, depth: usize) -> Result<V> {
        let c = self.call;
        let a = apis();
        let fail = |e: String| AudioError::new(INVALID_ARGUMENT, e);
        if depth > 64 {
            return Err(fail("The value is nested too deeply".into()));
        }
        Ok(match self.kind(value)? {
            Kind::Null => V::Null,
            Kind::Bool => V::Bool(c.boolean(a.types, value).map_err(fail)?),
            Kind::Number => V::Num(c.number(value).map_err(fail)?),
            Kind::String => V::Str(c.string(value).map_err(fail)?),
            Kind::Binary => V::Bin(c.bytes(a.bytes, value).map_err(fail)?),
            Kind::Array => {
                let n = c.array_len(a.collections, value).map_err(fail)?;
                let mut out = Vec::with_capacity(n);
                for k in 0..n {
                    let item = c.array_get(a.collections, value, k).map_err(fail)?;
                    out.push(self.convert(item, depth + 1)?);
                }
                V::Arr(out)
            }
            Kind::Struct => {
                let keys = c.struct_keys(a.collections, value).map_err(fail)?;
                let mut out = Vec::with_capacity(keys.len());
                for key in keys {
                    let item = c.struct_get(a.collections, value, &key).map_err(fail)?;
                    let v = match item {
                        Some(item) => self.convert(item, depth + 1)?,
                        None => V::Null,
                    };
                    out.push((key, v));
                }
                V::Map(out)
            }
            Kind::Other => match unsafe { c.object_data(value, OBJECT_KIND) } {
                Ok(ptr) => V::Obj(unsafe { ptr.cast::<Object>().as_ref() }.clone()),
                Err(_) => V::Other,
            },
        })
    }

    /// A number argument (BoxLang `double`)
    pub fn num(&self, i: usize, name: &str) -> Result<f64> {
        let v = self.value(i)?;
        v.as_num().ok_or_else(|| cast_error(&v, "double", name))
    }

    /// An optional number argument
    pub fn opt_num(&self, i: usize, name: &str) -> Result<Option<f64>> {
        if self.is_null(i) {
            Ok(None)
        } else {
            self.num(i, name).map(Some)
        }
    }

    /// A whole number argument (BoxLang `integer` or `long`): decimals are truncated as the JVM casts them
    pub fn int(&self, i: usize, name: &str) -> Result<i64> {
        let v = self.value(i)?;
        v.as_num()
            .map(|n| n.trunc() as i64)
            .ok_or_else(|| cast_error(&v, "integer", name))
    }

    /// A string argument
    pub fn string(&self, i: usize, name: &str) -> Result<String> {
        let v = self.value(i)?;
        if v.is_null() {
            return Ok(String::new());
        }
        v.as_text().ok_or_else(|| cast_error(&v, "string", name))
    }

    /// A boolean argument
    pub fn boolean(&self, i: usize, name: &str) -> Result<bool> {
        let v = self.value(i)?;
        v.as_bool().ok_or_else(|| cast_error(&v, "boolean", name))
    }

    /// An optional boolean argument
    pub fn opt_bool(&self, i: usize, name: &str) -> Result<Option<bool>> {
        if self.is_null(i) {
            Ok(None)
        } else {
            self.boolean(i, name).map(Some)
        }
    }

    /// An audio buffer argument
    pub fn buffer(&self, i: usize, name: &str) -> Result<Arc<AudioBuffer>> {
        require_buffer(&self.value(i)?, name)
    }

    /// An array argument
    pub fn array(&self, i: usize, name: &str) -> Result<Vec<V>> {
        match self.value(i)? {
            V::Arr(items) => Ok(items),
            other => Err(cast_error(&other, "array", name)),
        }
    }

    /// An optional array argument
    pub fn opt_array(&self, i: usize, name: &str) -> Result<Option<Vec<V>>> {
        if self.is_null(i) {
            Ok(None)
        } else {
            self.array(i, name).map(Some)
        }
    }

    /// A struct argument
    pub fn map(&self, i: usize, name: &str) -> Result<Vec<(String, V)>> {
        match self.value(i)? {
            V::Map(pairs) => Ok(pairs),
            other => Err(cast_error(&other, "struct", name)),
        }
    }

    /// An optional struct argument
    pub fn opt_map(&self, i: usize, name: &str) -> Result<Option<Vec<(String, V)>>> {
        if self.is_null(i) {
            Ok(None)
        } else {
            self.map(i, name).map(Some)
        }
    }

    /// A path made absolute the way `expandPath` does for the calling template
    pub fn path(&self, path: &str) -> Result<std::path::PathBuf> {
        let expanded = self
            .call
            .expand_path(apis().paths, path)
            .map_err(|e| AudioError::new(INVALID_ARGUMENT, e))?;
        Ok(std::path::PathBuf::from(expanded))
    }

    /// A module setting, read from the live settings struct
    pub fn setting(&self, name: &str) -> Option<V> {
        let settings = apis().settings?;
        let value = self.call.module_settings(settings).ok()?;
        let mut current = self.convert(value, 0).ok()?;
        for part in name.split('.') {
            current = current.get(part)?.clone();
        }
        Some(current)
    }
}

thread_local! {
    /// The arguments of the call this thread is running, so code deep in the module can read module settings
    static CURRENT: std::cell::Cell<*const c_void> = const { std::cell::Cell::new(std::ptr::null()) };
}

/// A module setting of the running call, such as `ffmpeg` or `ai.enabled`; None outside a call or when unset
pub fn setting(name: &str) -> Option<V> {
    let ptr = CURRENT.with(|c| c.get());
    if ptr.is_null() {
        return None;
    }
    // Set by dispatch for the duration of the handler on this same thread
    let args = unsafe { &*(ptr as *const Args<'_>) };
    args.setting(name)
}

/// A text module setting, trimmed; empty when unset or not text
pub fn setting_text(name: &str) -> String {
    match setting(name) {
        Some(V::Str(s)) => s.trim().to_string(),
        _ => String::new(),
    }
}

/// The error BoxLang raises when a value cannot be cast to an argument's type
fn cast_error(v: &V, ty: &str, name: &str) -> AudioError {
    AudioError::new(
        "BoxCastException",
        format!(
            "Argument [{name}] with a value of [{}] could not be cast to a [{ty}]",
            v.describe()
        ),
    )
}

/// The value must be an audio buffer
pub fn require_buffer(v: &V, name: &str) -> Result<Arc<AudioBuffer>> {
    match v {
        V::Obj(Object::Buffer(b)) => Ok(b.clone()),
        other => Err(AudioError::new(
            INVALID_ARGUMENT,
            format!(
                "The {name} argument must be an audio buffer, for example from audioLoad() or audioSilence(), but was {}",
                other.describe()
            ),
        )),
    }
}

/// The member functions of each object, by method name, mapped to the registered providers
fn methods(object: &Object) -> &'static str {
    match object {
        Object::Buffer(_) => crate::bifs::BUFFER_METHODS,
        Object::Mixer(_) => crate::bifs::MIXER_METHODS,
        Object::Playback(_) => crate::bifs::PLAYBACK_METHODS,
        Object::Timeline(_) => crate::bifs::TIMELINE_METHODS,
        Object::Sampler(_) => crate::bifs::SAMPLER_METHODS,
        Object::Curve(_) => crate::bifs::CURVE_METHODS,
    }
}

unsafe extern "C" fn drop_object(data: *mut c_void) {
    // Never unwind across the ABI
    let _ = std::panic::catch_unwind(|| unsafe { drop(Box::from_raw(data.cast::<Object>())) });
}

fn build(call: &Call<'_>, value: V, depth: usize) -> std::result::Result<Value, String> {
    let a = apis();
    if depth > 64 {
        return Err("The result is nested too deeply".into());
    }
    match value {
        V::Null | V::Other => call.null_new(),
        V::Bool(b) => call.bool_new(b),
        V::Num(n) => call.number_new(n),
        V::Int(i) => call.int_new(a.integers, i),
        V::Str(s) => call.string_new(&s),
        V::Bin(b) => call.bytes_new(a.bytes, &b),
        V::Arr(items) => {
            let array = call.array_new(a.collections)?;
            for item in items {
                let v = build(call, item, depth + 1)?;
                call.array_push(a.collections, array, v)?;
            }
            Ok(array)
        }
        V::Map(pairs) => {
            let s = call.struct_new_with(a.structs, true, false)?;
            for (k, v) in pairs {
                let v = build(call, v, depth + 1)?;
                call.struct_set(s, &k, v)?;
            }
            Ok(s)
        }
        V::Obj(object) => {
            let m = methods(&object);
            let data = Box::into_raw(Box::new(object));
            match unsafe { call.object_new(OBJECT_KIND, data.cast(), drop_object, m) } {
                Ok(v) => Ok(v),
                Err(e) => {
                    unsafe { drop(Box::from_raw(data)) };
                    Err(e)
                }
            }
        }
    }
}

/// The handler of a function: plain arguments in, a plain value or an error out
pub type Handler = fn(&Args<'_>) -> Result<V>;

/// Run a handler for a host call: read the arguments, build the result, or raise the error with its type
///
/// # Safety
/// The pointers must be the ones the host passed to the invocation callback.
pub unsafe fn dispatch(
    ctx: Context,
    api: *const ValuesV1,
    args: *const Value,
    len: usize,
    out: *mut Value,
    handler: Handler,
) -> i32 {
    unsafe {
        guarded(ctx, api, out, || {
            let call = Call::new(ctx, api, args, len);
            let a = Args { call: &call, len };
            let previous = CURRENT.with(|c| c.replace(&a as *const Args<'_> as *const c_void));
            let result = handler(&a);
            CURRENT.with(|c| c.set(previous));
            match result {
                Ok(v) => build(&call, v, 0),
                Err(e) => Err(call.error_typed(apis().errors, e.kind, &e.message, "")),
            }
        })
    }
}

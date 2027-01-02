use super::Result;
use serde_derive_internals::{
    ast::{Container, Data, Field, Style, Variant},
    attr::{Default as SerdeDefault, TagType},
};
use std::fmt::Write;
use syn::{GenericArgument, PathArguments, Type};

pub fn preamble() -> String {
    include_str!("helpers.dart").to_owned()
}

// These newtypes implement Deserialize by hand in wire.rs. Keep their bounds
// tied to Rust and exercise both decoders on the same boundary samples.
fn scalar(out: &mut String, name: &str) -> Result<()> {
    match name {
        "WireU64" => writeln!(
            out,
            r#"
final class {name} implements Comparable<{name}> {{
  final String value;
  static const _max = '{}';
  static final _nonDigit = RegExp('[^0-9]');

  {name}(this.value) {{
    if (value.isEmpty || value.length > _max.length ||
        (value.length > 1 && value.startsWith('0')) || _nonDigit.hasMatch(value) ||
        (value.length == _max.length && value.compareTo(_max) > 0)) {{
      _invalid('canonical unsigned 64-bit decimal');
    }}
  }}

  factory {name}.fromJson(Object? value) => {name}(_string(value));
  String toJson() => value;

  @override
  int compareTo({name} other) => value.length == other.value.length
      ? value.compareTo(other.value) : value.length.compareTo(other.value.length);

  @override
  bool operator ==(Object other) => other is {name} && value == other.value;
  @override
  int get hashCode => value.hashCode;
}}
"#,
            u64::MAX
        )?,
        "InlineText" => writeln!(
            out,
            r#"
final class {name} {{
  final String value;
  static const maxBytes = {};

  {name}(this.value) {{
    if (value.length > maxBytes || utf8.encode(_string(value)).length > maxBytes) {{
      _invalid('inline text within the UTF-8 byte limit');
    }}
  }}

  factory {name}.fromJson(Object? value) => value is String ? {name}(value) : _invalid('{name}');
  String toJson() => value;
}}
"#,
            flint_protocol::INLINE_LIMIT
        )?,
        _ => return Err(format!("unsupported newtype {name}").into()),
    }
    Ok(())
}

enum Codec {
    Primitive(&'static str, &'static str),
    Model(String),
    Pair,
    List(Box<Codec>),
    Optional(Box<Codec>),
}

impl Codec {
    fn parse(ty: &Type) -> Result<Self> {
        if let Type::Tuple(tuple) = ty
            && tuple.elems.len() == 2
            && tuple
                .elems
                .iter()
                .all(|elem| matches!(elem, Type::Path(path) if path.path.is_ident("f64")))
        {
            return Ok(Self::Pair);
        }
        let Type::Path(path) = ty else {
            return Err("unsupported wire type".into());
        };
        let segment = path.path.segments.last().ok_or("missing type name")?;
        let name = segment.ident.to_string();
        if let PathArguments::AngleBracketed(args) = &segment.arguments {
            let Some(GenericArgument::Type(inner)) = args.args.first() else {
                return Err(format!("missing type parameter for {name}").into());
            };
            let item = Self::parse(inner)?;
            return match name.as_str() {
                "Option" => Ok(Self::Optional(Box::new(item))),
                "Vec" => Ok(Self::List(Box::new(item))),
                "Box" => Ok(item),
                _ => Err(format!("unsupported generic {name}").into()),
            };
        }
        match name.as_str() {
            "String" => Ok(Self::Primitive("String", "_string")),
            "bool" => Ok(Self::Primitive("bool", "_boolean")),
            "f64" => Ok(Self::Primitive("double", "_double")),
            "u8" => Ok(Self::Primitive("int", "_u8")),
            "u32" => Ok(Self::Primitive("int", "_u32")),
            "u64" => Ok(Self::Primitive("int", "_u64")),
            "i32" => Ok(Self::Primitive("int", "_i32")),
            _ if name.starts_with(char::is_uppercase) => Ok(Self::Model(name)),
            _ => Err(format!("unsupported primitive {name}").into()),
        }
    }

    fn dart_type(&self) -> String {
        match self {
            Self::Primitive(ty, _) => (*ty).into(),
            Self::Model(name) => name.to_owned(),
            Self::Pair => "(double, double)".into(),
            Self::List(item) => format!("List<{}>", item.dart_type()),
            Self::Optional(item) => format!("{}?", item.dart_type()),
        }
    }

    fn decode(&self, value: &str) -> String {
        match self {
            Self::List(item) => format!("_list({value}, {})", item.decoder()),
            Self::Optional(item) => format!("_optional({value}, {})", item.decoder()),
            _ => format!("{}({value})", self.decoder()),
        }
    }

    fn decoder(&self) -> String {
        match self {
            Self::Primitive(_, check) => (*check).into(),
            Self::Model(name) => format!("{name}.fromJson"),
            Self::Pair => "_pair".into(),
            Self::List(_) | Self::Optional(_) => format!("(v) => {}", self.decode("v")),
        }
    }

    fn encode(&self, field: &str) -> String {
        match self {
            Self::Primitive(_, check) => format!("{check}({field})"),
            Self::Model(_) => format!("{field}.toJson()"),
            Self::Pair => format!("[_double({field}.$1), _double({field}.$2)]"),
            Self::List(item) => format!(
                "{field}.map((v) => {}).toList(growable: false)",
                item.encode("v")
            ),
            Self::Optional(item) => match item.as_ref() {
                Self::Model(_) => format!("{field}?.toJson()"),
                Self::List(_) => item.encode(&format!("{field}?")),
                Self::Primitive(_, check) => format!("_optional({field}, {check})"),
                _ => format!(
                    "{field} == null ? null : {}",
                    item.encode(&format!("{field}!"))
                ),
            },
        }
    }
}

fn lower_camel(name: &str) -> String {
    let mut result = String::new();
    for part in name.split('_') {
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            result.push(if result.is_empty() {
                first.to_ascii_lowercase()
            } else {
                first.to_ascii_uppercase()
            });
            result.extend(chars);
        }
    }
    result
}

fn record(
    out: &mut String,
    name: &str,
    fields: &[Field<'_>],
    strict: bool,
    variant: Option<(&str, &str, &str)>,
) -> Result<()> {
    let mut params = String::new();
    let mut decode = String::new();
    let mut encode = String::new();
    let mut keys = String::new();
    if let Some((parent, tag, value)) = variant {
        writeln!(out, "final class {name} extends {parent} {{")?;
        write!(encode, "'{tag}':'{value}',")?;
        write!(keys, "'{tag}',")?;
    } else {
        writeln!(out, "final class {name} {{")?;
    }
    for field in fields {
        let key = field.attrs.name().serialize_name();
        if key != field.attrs.name().deserialize_name()
            || field.attrs.skip_serializing()
            || field.attrs.skip_deserializing()
            || field.attrs.flatten()
        {
            return Err(format!("unsupported Serde field {name}.{key}").into());
        }
        let ident = lower_camel(
            &field
                .original
                .ident
                .as_ref()
                .ok_or("expected named field")?
                .to_string(),
        );
        let codec = match (name, key) {
            ("DesktopCommandSetPluginEnabled" | "PluginInfo", "dir_name") => {
                Codec::Primitive("String", "_pluginDirName")
            }
            // #[serde(with = "optional_micros")] uses the canonical string codec.
            ("BudgetConfig", "session_budget_usd_micros" | "daily_budget_usd_micros") => {
                Codec::Optional(Box::new(Codec::Model("WireU64".into())))
            }
            _ => Codec::parse(field.ty)?,
        };
        writeln!(out, "final {} {ident};", codec.dart_type())?;
        write!(keys, "'{key}',")?;
        let mut decoded = codec.decode(&format!("json['{key}']"));
        // Serde's explicit Option::deserialize requires the key even for a null reset.
        let required_nullable = (name, key) == ("DesktopCommandSetPluginEnabled", "enabled");
        if required_nullable {
            decoded = format!("json.containsKey('{key}') ? {decoded} : _invalid('{key}')");
        }
        let constructor_default = match (name, key) {
            ("DesktopSettings", "budget") => Some("const BudgetConfig()"),
            ("BudgetConfig", "context_warn_percent") => Some("80"),
            ("BudgetConfig", "confirm_before_over_budget") => Some("true"),
            ("DesktopSettings", "compression") => Some("const CompressionConfig()"),
            ("CompressionConfig", "auto_enabled") => Some("true"),
            ("WorkspaceRuntimeEnvDocker", "network_disabled" | "read_only_rootfs") => None,
            _ if field.attrs.default().is_none() => None,
            _ => match &codec {
                Codec::Optional(_) => None,
                Codec::List(_) => Some("const []"),
                Codec::Primitive("bool", _) => Some("false"),
                Codec::Primitive("String", _) => Some("''"),
                Codec::Primitive("int", _) => Some("0"),
                Codec::Model(ty) if ty == "GoalStatus" => Some("GoalStatus.active"),
                _ => return Err(format!("unsupported default {name}.{key}").into()),
            },
        };
        if let Some(value) = constructor_default {
            write!(params, "this.{ident} = {value},")?;
        } else {
            if required_nullable || !matches!(codec, Codec::Optional(_)) {
                params.push_str("required ");
            }
            write!(params, "this.{ident},")?;
        }
        // Keep Docker flags required in Dart. Serde defaults apply only to absent keys.
        let decode_default = match (&codec, field.attrs.default()) {
            (Codec::Primitive("bool", _), SerdeDefault::Default) => Some("false"),
            (Codec::Primitive("bool", _), SerdeDefault::Path(path))
                if path.path.is_ident("default_network_disabled") =>
            {
                Some("true")
            }
            _ => constructor_default,
        };
        if let Some(value) = decode_default {
            write!(
                decode,
                "{ident}: json.containsKey('{key}') ? {decoded} : {value},"
            )?;
        } else {
            write!(decode, "{ident}: {decoded},")?;
        }
        write!(encode, "'{key}': {},", codec.encode(&ident))?;
    }
    if fields.is_empty() {
        writeln!(out, "const {name}();")?;
    } else {
        writeln!(out, "const {name}({{{params}}});")?;
    }
    let check = if strict {
        format!(", const {{{keys}}}")
    } else {
        String::new()
    };
    let factory = if variant.is_some() {
        "_decode"
    } else {
        "fromJson"
    };
    let binding = if fields.is_empty() {
        ""
    } else {
        "final json = "
    };
    writeln!(
        out,
        "factory {name}.{factory}(Object? value) {{ {binding}_object(value{check}); return {name}({decode}); }}"
    )?;
    if variant.is_some() {
        writeln!(out, "@override")?;
    }
    writeln!(out, "Map<String, Object?> toJson() => {{{encode}}}; }}")?;
    Ok(())
}

fn enumeration(out: &mut String, name: &str, variants: &[Variant<'_>]) -> Result<()> {
    writeln!(out, "enum {name} {{")?;
    for variant in variants {
        if !matches!(variant.style, Style::Unit) {
            return Err(format!("expected unit variant of {name}").into());
        }
        writeln!(
            out,
            "{}('{}'),",
            lower_camel(&variant.ident.to_string()),
            variant.attrs.name().serialize_name()
        )?;
    }
    writeln!(out, "; const {name}(this._wire); final String _wire;
        factory {name}.fromJson(Object? value) => values.firstWhere((item) => item._wire == value, orElse: () => _invalid('{name}'));
        String toJson() => _wire; }}")?;
    Ok(())
}

pub fn container(out: &mut String, model: &Container<'_>) -> Result<()> {
    let name = model.ident.to_string();
    let strict = model.attrs.deny_unknown_fields();
    match &model.data {
        Data::Struct(Style::Newtype, _) => scalar(out, &name),
        Data::Struct(Style::Struct, fields) => record(out, &name, fields, strict, None),
        Data::Enum(variants) => match model.attrs.tag() {
            TagType::External => enumeration(out, &name, variants),
            TagType::Internal { tag } => {
                writeln!(
                    out,
                    "sealed class {name} {{ const {name}(); Map<String, Object?> toJson();
                    factory {name}.fromJson(Object? value) => switch (_object(value)['{tag}']) {{"
                )?;
                for variant in variants {
                    let key = variant.attrs.name().serialize_name();
                    writeln!(out, "'{key}' => {name}{}._decode(value),", variant.ident)?;
                }
                writeln!(out, "_ => _invalid('{name} tag'), }}; }}")?;
                for variant in variants {
                    let key = variant.attrs.name().serialize_name();
                    let class = format!("{name}{}", variant.ident);
                    record(
                        out,
                        &class,
                        &variant.fields,
                        strict,
                        Some((&name, tag, key)),
                    )?;
                }
                Ok(())
            }
            _ => Err(format!("unsupported Serde tag for {name}").into()),
        },
        _ => Err(format!("unsupported Serde shape for {name}").into()),
    }
}

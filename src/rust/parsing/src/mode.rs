#[allow(unused_imports)]
use log::info;

use rhai::{EvalAltResult, ImmutableString};
use semver::{Version, VersionReq};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use toml::Spanned;
use wasm_bindgen::prelude::*;

use crate::bind::command::{Command, CommandInput};
use crate::bind::foreach::all_characters;
use crate::bind::{
    Binding, BindingCodes, BindingOutput, ReifiedBinding, TEXT_FOCUS_CONDITION, UNKNOWN_RANGE,
};
use crate::clone_resolve;
use crate::error::{Context, ErrorContext, ParseError, Result, ResultVec, err};
use crate::expression::Scope;
use crate::expression::value::{Expanding, Expression, TypedValue, Value};
use crate::file::KeyFileResult;
use crate::resolve;
use crate::util::{LeafValue, Resolving};
use crate::{err, wrn};

// DESIGN NOTE: the rust code follows a pattern across several TOML-defined top level
// fields. There is a `[Type]Input` and `[Type]` object where `[Type]Input` contains useful
// information for generating error messages and may have partially defined fields. These
// are then merged/resolved with information from other sections of the parsed file and the
// final data is passed to a constructor for `[Type]`. This constructor will return `Err`
// objects if required fields are missing and the final result is in a format that is
// relatively ergonomic for accessing field values, because the values have already been
// validated

/// @bindingField mode
/// @order -1
/// @description array describing behavior of keybinding modes
///
/// The `mode` element defines a distinct keybinding mode. Like vim modes, they affect which
/// keybindings are currently active.
///
/// **Example**
///
/// ```toml
/// [[mode]]
/// name = "normal"
/// default = true
/// cursorShape = "Block"
/// highlight = "Highlight"
///
/// [[mode]]
/// name = "insert"
/// cursorShape = "Line"
/// highlight = "NoHighlight"
/// whenNoBinding = "insertCharacters"
/// ```
///
/// If no keybinding modes are defined, an implicit mode is defined as follows:
///
/// ```toml
/// [[mode]]
/// name = "default"
/// default = true
/// cursorShape = "Line"
/// highlight = "NoHighlight"
/// whenNoBinding = "insertCharacters"
/// ```
///
/// ## Fields
///
/// In the below field descriptions note that:
///
/// - ❗ denotes a required field.
/// - ⚡ denotes that a field can include runtime [expressions](/expressions/index)
///
#[allow(non_snake_case)]
#[derive(Deserialize, Clone, Debug)]
pub struct ModeInput {
    /// @forBindingField mode
    ///
    /// - ❗`name`: The name of the mode; displayed in the bottom left corner of VSCode. the
    ///   mode "capture" is reserved and cannot be used.
    ///   See [capture mode](/bindings/mode#capture-mode) below for details.
    name: String,

    /// @forBindingField mode
    ///
    /// - `default`: whether this mode is the default when the editor is opened. There
    ///   should be exactly one default mode. All keybindings without an explicit
    ///   mode use this mode.
    default: Option<bool>,
    /// @forBindingField mode
    ///
    /// - ⚡ `highlight`: Whether and how to highlight the name of this mode in the bottom left
    ///   corner of VSCode. Possible values are:
    ///     - `NoHighlight` does not add coloring
    ///     - `Highlight` adds warning related colors (usually orange)
    ///     - `Alert` adds error related colors (usually red)
    highlight: Option<Spanned<TypedValue<ModeHighlight>>>,
    /// @forBindingField mode
    ///
    /// - ⚡ `cursorShape`: The shape of the cursor when in this mode. One of the following:
    ///   - `Line`
    ///   - `Block`
    ///   - `Underline`
    ///   - `LineThin`
    ///   - `BlockOutline`
    ///   - `UnderlineThin`
    cursorShape: Option<Spanned<TypedValue<CursorShape>>>,
    /// @forBindingField mode
    ///
    /// - `whenNoBinding`: How to respond to keys when there is no binding for them in this
    /// mode. The options are:
    ///   - `"ignoreCharacters"`: The mode will introduce implicit bindings that cause any
    ///     characters that are typed to be ignored. This is the default behavior when you
    ///     explicitly define a mode in your file.
    ///   - `"insertCharacters"`: The mode defines no implicit bindings. Pressing characters
    ///     will cause text to be inserted into a file, as usual. This is the default
    ///     behavior for the implicitly defined "default" mode. If you define modes
    ///     explicitly at least one of them must be set to `"insertCharacters"`; otherwise the
    ///     user could not type.
    ///   - `{"useMode": "[mode]"}`: fallback to the keybindings and behavior defined in
    ///     another mode.
    ///   - `{"run": [<commands>]}`: every character pressed is stored in `key.captured`.
    ///     Then `commands` are run, as per the fields allowed when
    ///     [running multiple commands](/bindings/bind#running-multiple-commands) in
    ///     `[[bind]]`.
    #[serde(default)]
    whenNoBinding: Option<Spanned<WhenNoBindingInput>>,

    /// @forBindingField mode
    ///
    /// - ⚡ `displayName (default=legacy behavior)`: How the mode is described to a user.
    ///   This shows up in the status bar. When there is no displayName, the legacy behavior
    ///   (before `displayName` was implemented) is used. Normally this means the
    ///   `displayName == name`, but if `key.record` is true the name is `rec: $name`.
    displayName: Option<Spanned<TypedValue<String>>>,

    #[serde(flatten)]
    other_fields: HashMap<String, toml::Value>,
}

/// @forBindingField mode
///
/// ## Capture Mode
///
/// Master Key always defines an implicit mode named `"capture"`, which cannot be defined in
/// `[[mode]]` by the user. It is activated while a command awaits typed keys in the editor,
/// for the following commands:
///
/// - [`master-key.captureKeys`](/commands/captureKeys)
/// - [`master-key.search`](/commands/search) when `acceptAfter` is set
/// - [`master-key.replaceChar`](/commands/replaceChar)
/// - [`master-key.insertChar`](/commands/insertChar).
///
/// While in capture mode:
///
/// - Typed characters are appended to the captured text.
/// - Any binding defined for the `capture` mode takes precedence over capturing that key.
/// - By default backspace is bound to  [`master-key.captureBackspace`](/commands/captureBackspace),
///   removing the last captured character. In one-character prompts
///   ([`master-key.replaceChar`](/commands/replaceChar) and
///   [`master-key.insertChar`](/commands/insertChar)), where there is nothing to remove,
///   Backspace cancels the command.
/// - By default enter is bound to [`master-key.captureAccept`](/commands/captureAccept), accepting
///   the captured text so far. If the captured text is empty, the command is canceled.
/// - Commands with an `acceptAfter` argument stop capturing automatically once that many
///   characters have been entered.
/// - A binding that switches modes (such as Escape →
///   [`master-key.enterNormal`](/commands/enterNormal)) cancels the command, even if
///   some keys have already been captured.
///
/// To override one of the default bindings, define a binding for
/// the key in the `capture` mode:
///
///   ```toml
///   [[bind]]
///   mode = '{{all_modes() + ["capture"]}}'
///   key = "backspace"
///   command = "master-key.enterNormal"
///   ```

impl Expanding for ModeInput {
    fn is_constant(&self) -> bool {
        return self.highlight.is_constant()
            && self.cursorShape.is_constant()
            && self.displayName.is_constant();
    }

    fn map_expressions<F>(self, f: &mut F) -> ResultVec<Self>
    where
        F: FnMut(Expression) -> Result<Value>,
    {
        let mut errors = Vec::new();
        let result = ModeInput {
            name: self.name,
            default: self.default,
            highlight: self.highlight.map_expressions(f).unwrap_or_else(|mut e| {
                errors.append(&mut e.errors);
                None
            }),
            cursorShape: self.cursorShape.map_expressions(f).unwrap_or_else(|mut e| {
                errors.append(&mut e.errors);
                None
            }),
            whenNoBinding: self.whenNoBinding,
            displayName: self.displayName.map_expressions(f).unwrap_or_else(|mut e| {
                errors.append(&mut e.errors);
                None
            }),
            other_fields: self.other_fields,
        };
        if errors.len() > 0 {
            return Err(errors.into());
        } else {
            return Ok(result);
        }
    }
}

impl Default for ModeInput {
    fn default() -> Self {
        return ModeInput {
            name: "default".to_string(),
            displayName: Some(Spanned::new(
                UNKNOWN_RANGE,
                TypedValue::Constant("".to_string()),
            )),
            default: Some(true),
            highlight: None,
            cursorShape: None,
            whenNoBinding: Some(Spanned::new(
                UNKNOWN_RANGE,
                WhenNoBindingInput::InsertCharacters,
            )),
            other_fields: HashMap::new(),
        };
    }
}

#[derive(Clone, Debug, Default)]
pub enum WhenNoBindingInput {
    #[default]
    IgnoreCharacters,
    InsertCharacters,
    UseMode(String),
    Run(Vec<CommandInput>),
}

// we use a custom serializer here to improve the error messages; use the default untagged
// enum deserializer causes fairly generic messages, because the automated boilplate it
// produces doesn't know how to say which of a given set of enums is really responsible for
// the error
impl<'de> serde::de::Deserialize<'de> for WhenNoBindingInput {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        // Define a visitor struct
        struct WhenNoBindingInputVisitor;

        impl<'de> serde::de::Visitor<'de> for WhenNoBindingInputVisitor {
            type Value = WhenNoBindingInput;

            // This is our main custom error message!
            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str(
                    "a string ('ignoreCharacters' or 'insertCharacters') or a single-key object ('useMode: <string>' or 'run: [<commands>]')",
                )
            }

            // Handles the unit variants: "ignore" and "insert"
            fn visit_str<E>(self, v: &str) -> std::result::Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                match v {
                    "ignoreCharacters" => Ok(WhenNoBindingInput::IgnoreCharacters),
                    "insertCharacters" => Ok(WhenNoBindingInput::InsertCharacters),
                    other => Err(serde::de::Error::custom(format_args!(
                        "unexpected string value '{}', expected 'ignoreCharacters' or 'insertCharacters'",
                        other
                    ))),
                }
            }

            // Handles the newtype variants: UseMode(String) and Run(...)
            fn visit_map<A>(self, mut map: A) -> std::result::Result<Self::Value, A::Error>
            where
                A: serde::de::MapAccess<'de>,
            {
                // We expect exactly one key
                let key: String = match map.next_key()? {
                    Some(key) => key,
                    Option::None => {
                        return Err(serde::de::Error::custom(
                            "expected object with one key ('useMode' or 'run'), but got empty object",
                        ));
                    }
                };

                // Deserialize the value based on the key
                let result = match key.as_str() {
                    "useMode" => {
                        let val = map.next_value::<String>()?;
                        Ok(WhenNoBindingInput::UseMode(val))
                    }
                    "run" => {
                        let val = map.next_value::<Vec<CommandInput>>()?;
                        Ok(WhenNoBindingInput::Run(val))
                    }
                    other => Err(serde::de::Error::custom(format_args!(
                        "unknown key `{other}`, expected 'useMode' or 'run'",
                    ))),
                }?;

                // Check for any extra keys, which is an error
                if let Some(next_key) = map.next_key::<String>()? {
                    return Err(serde::de::Error::custom(format_args!(
                        "expected object with only one key but found extra key `{next_key}`",
                    )));
                }

                Ok(result)
            }
        }

        // Tell Serde we can deserialize from *either* a string or a map.
        // `deserialize_any` will call the appropriate visitor method.
        deserializer.deserialize_any(WhenNoBindingInputVisitor)
    }
}

impl LeafValue for WhenNoBindingInput {}

#[wasm_bindgen]
#[derive(Deserialize, Serialize, Clone, Debug, Default)]
pub enum ModeHighlight {
    #[default]
    NoHighlight,
    Highlight,
    Alert,
}
impl LeafValue for ModeHighlight {}

impl From<TypedValue<ModeHighlight>> for ModeHighlight {
    fn from(value: TypedValue<ModeHighlight>) -> Self {
        return match value {
            TypedValue::Constant(x) => x,
            TypedValue::Variable(value) => panic!("Unresolved variable value: {value:?}"),
        };
    }
}

#[wasm_bindgen]
#[derive(Deserialize, Serialize, Clone, Debug, Default)]
pub enum CursorShape {
    #[default]
    Line,
    Block,
    Underline,
    LineThin,
    BlockOutline,
    UnderlineThin,
}
impl LeafValue for CursorShape {}

impl From<TypedValue<CursorShape>> for CursorShape {
    fn from(value: TypedValue<CursorShape>) -> Self {
        return match value {
            TypedValue::Constant(x) => x,
            TypedValue::Variable(value) => panic!("Unresolved variable value: {value:?}"),
        };
    }
}

#[derive(Serialize, Clone, Debug)]
#[allow(non_snake_case)]
pub struct Mode {
    name: String,
    displayName: Option<TypedValue<String>>,
    default: bool,
    highlight: TypedValue<ModeHighlight>,
    cursorShape: TypedValue<CursorShape>,
    pub(crate) whenNoBinding: WhenNoBinding,
}

#[derive(Clone, Debug)]
#[wasm_bindgen(getter_with_clone)]
#[allow(non_snake_case)]
pub struct ReifiedMode {
    pub name: String,
    pub displayName: Option<String>,
    pub default: bool,
    pub highlight: ModeHighlight,
    pub cursorShape: CursorShape,
    pub(crate) whenNoBinding: WhenNoBinding,
}

impl ReifiedMode {
    pub fn new(mode: &Mode, scope: &mut Scope) -> ResultVec<ReifiedMode> {
        // when there is no display name defined, we use the mode name
        // as the display name
        return Ok(ReifiedMode {
            name: mode.name.clone(),
            displayName: clone_resolve!(mode, displayName, scope)?,
            default: mode.default,
            highlight: clone_resolve!(mode, highlight, scope)?,
            cursorShape: clone_resolve!(mode, cursorShape, scope)?,
            whenNoBinding: mode.whenNoBinding.clone(),
        });
    }
}

// this is only run in the typescript code, so we ignore coverage
#[wasm_bindgen]
#[cfg_attr(coverage_nightly, coverage(off))]
impl ReifiedMode {
    #[allow(non_snake_case)]
    pub fn whenNoBinding(&self) -> WhenNoBindingHeader {
        return match &self.whenNoBinding {
            WhenNoBinding::IgnoreCharacters => WhenNoBindingHeader::IgnoreCharacters,
            WhenNoBinding::InsertCharacters => WhenNoBindingHeader::InsertCharacters,
            WhenNoBinding::UseMode(_) => WhenNoBindingHeader::UseMode,
            WhenNoBinding::Run(_) => WhenNoBindingHeader::Run,
        };
    }

    pub fn run_commands(&self, bindings: &mut KeyFileResult) -> ReifiedBinding {
        if let WhenNoBinding::Run(commands) = &self.whenNoBinding {
            return ReifiedBinding::from_commands(
                commands.iter().map(Command::clone).collect(),
                &bindings.scope,
            );
        } else {
            return ReifiedBinding::noop(&bindings.scope);
        }
    }
}

#[derive(Clone, Debug, Serialize, Default, PartialEq)]
pub enum WhenNoBinding {
    #[default]
    IgnoreCharacters,
    InsertCharacters,
    UseMode(String),
    Run(Vec<Command>),
}

#[wasm_bindgen]
pub enum WhenNoBindingHeader {
    IgnoreCharacters,
    InsertCharacters,
    UseMode,
    Run,
}

impl LeafValue for WhenNoBinding {}

impl Resolving<WhenNoBinding> for WhenNoBindingInput {
    fn resolve(self, name: &'static str, scope: &mut Scope) -> ResultVec<WhenNoBinding> {
        return Ok(match self {
            WhenNoBindingInput::IgnoreCharacters => WhenNoBinding::IgnoreCharacters,
            WhenNoBindingInput::InsertCharacters => WhenNoBinding::InsertCharacters,
            WhenNoBindingInput::UseMode(mode) => WhenNoBinding::UseMode(mode.resolve(name, scope)?),
            WhenNoBindingInput::Run(commands) => WhenNoBinding::Run(commands.resolve(name, scope)?),
        });
    }
}

#[wasm_bindgen]
impl Mode {
    pub(crate) fn new(
        input: ModeInput,
        scope: &mut Scope,
        warnings: &mut Vec<ParseError>,
        version: &Version,
    ) -> ResultVec<Self> {
        scope.parse_asts(&input)?;

        if let Some(ref x) = input.whenNoBinding {
            let span = x.span().clone();
            if let WhenNoBindingInput::UseMode(mode) = x.as_ref() {
                if !scope.modes.contains(mode) {
                    Err(err!("mode `{mode}` is not defined")).with_range(&span)?;
                }
            }
        }

        // warning about unknown fields
        for (key, _) in &input.other_fields {
            let err: Result<()> = Err(wrn!(
                "The field `{}` is unrecognized and will be ignored",
                key,
            ));
            warnings.push(err.unwrap_err());
        }

        if !VersionReq::parse("2.3").unwrap().matches(version) {
            if let Some(name) = &input.displayName {
                let span = name.span().clone();
                Err(err!(
                    "`displayName` is only defined in version 2.3. Bump `version` \
                          to 2.3 or higher."
                ))
                .with_range(&span)?;
            }
            // NOTE: we don't need to check if `displayName` is an expression
            // because it was introduced in the same tagged version as
            // expression handling within `[[mode]]`.
            if let Some(highlight) = &input.highlight {
                let span = highlight.span().clone();
                if let TypedValue::Variable(_) = highlight.as_ref() {
                    Err(err!(
                        "`highlight` only supports expressions in version 2.3. Bump \
                            `version` to 2.3 or higher."
                    ))
                    .with_range(&span)?;
                }
            }
            if let Some(shape) = &input.cursorShape {
                let span = shape.span().clone();
                if let TypedValue::Variable(_) = shape.as_ref() {
                    Err(err!(
                        "`cursorShape` only supports expressions in version 2.3. Bump \
                            `version` to 2.3 or higher."
                    ))
                    .with_range(&span)?;
                }
            }
        }

        return Ok(Mode {
            name: resolve!(input, name, scope)?,
            displayName: resolve!(input, displayName, scope)?,
            default: resolve!(input, default, scope)?,
            highlight: resolve!(input, highlight, scope)?,
            cursorShape: resolve!(input, cursorShape, scope)?,
            whenNoBinding: resolve!(input, whenNoBinding, scope)?,
        });
    }

    // this generates a sequence of commands used to ignore types characters in a mode
    // using `whenNoBinding = "ignoreCharacters"`.
    fn create_ignore_characters(name: &str, scope: &Scope, result: &mut Vec<BindingOutput>) {
        for k in all_characters() {
            let when: String;
            if name != &scope.default_mode {
                when = format!("master-key.mode == '{}' && {TEXT_FOCUS_CONDITION}", name)
            } else {
                when = format!(
                    "(!master-key.mode || master-key.mode == '{}') && {TEXT_FOCUS_CONDITION}",
                    name
                )
            }
            result.push(BindingOutput::Ignore {
                key: k,
                when: Some(when),
            });
        }
    }
}

#[derive(Serialize, Clone, Debug)]
pub struct Modes {
    pub(crate) map: HashMap<String, Mode>,
    pub default: String,
}

impl Modes {
    pub(crate) fn new(
        input: Option<Vec<Spanned<ModeInput>>>,
        source: Option<&crate::file::KeyFile>,
        scope: &mut Scope,
        warnings: &mut Vec<ParseError>,
        version: &Version,
    ) -> ResultVec<Self> {
        // define the set of available modes and check that:
        // 1. there is one default mode,
        // 2. all modes are unique
        // 3. at least one mode allows the user to type keys
        // 4. no mode is == "capture": this is a reserved mode used internally
        let mut all_mode_names = HashSet::new();
        let mut default_mode = None;
        let mut first_mode_span = UNKNOWN_RANGE;

        if let Some(source_file) = source {
            default_mode = Some(source_file.mode.default.clone());
            for mode in source_file.mode.map.keys() {
                all_mode_names.insert(mode.clone());
            }
        }
        let mut errors = Vec::new();

        for mode in input.iter().flatten() {
            if first_mode_span == UNKNOWN_RANGE {
                first_mode_span = mode.span().clone();
            }
            let mode_name = mode.as_ref().name.clone();
            if all_mode_names.contains(&mode_name) {
                let result: Result<()> =
                    Err(err("mode name is not unique")).with_range(&mode.span());
                errors.push(result.unwrap_err());
            }
            if mode.as_ref().default.unwrap_or_default() {
                if let Some(old_default) = default_mode {
                    let result: Result<()> =
                        Err(err!("default mode already set to `{old_default}"))
                            .with_range(&mode.span());
                    errors.push(result.unwrap_err());
                }
                default_mode = Some(mode_name.clone());
            }
            if mode_name == "capture" {
                let result: Result<()> = Err(err!(
                    "The mode `capture` is implicitly defined, and should never \
                                be defined by the user."
                ))
                .with_range(&mode.span());
                errors.push(result.unwrap_err());
            }
            all_mode_names.insert(mode_name);
        }

        let old_modes = scope.modes.clone();
        let old_default_mode = scope.default_mode.clone();
        scope.modes = all_mode_names;
        scope.default_mode = default_mode.clone().unwrap_or_else(|| String::new());

        // create `Mode` objects
        let mut modes = HashMap::new();
        for mode in input.into_iter().flatten() {
            let span = mode.span().clone();
            let mode_name = mode.as_ref().name.clone();
            let mut mode_warnings = Vec::new();
            match Mode::new(mode.into_inner(), scope, &mut mode_warnings, version).with_range(&span)
            {
                Ok(x) => {
                    modes.insert(mode_name, x);
                }
                Err(e) => {
                    // if we fail to define the modes revert the mode information stored
                    // in scope
                    scope.modes = old_modes.clone();
                    scope.default_mode = old_default_mode.clone();
                    errors.append(&mut e.errors.clone());
                }
            };

            mode_warnings
                .iter_mut()
                .for_each(|w| w.contexts.push(Context::Range(span.clone())));
            warnings.append(&mut mode_warnings)
        }
        if let Some(source_file) = source {
            modes.extend(source_file.mode.map.clone());
        } else if modes.len() == 0 {
            // there are no modes explicitly specified in either a source file or the
            // current file, we use the default set of modes
            let default_modes = Modes::default();
            modes = default_modes.map;
            default_mode = Some(default_modes.default.clone());
            scope.modes = modes.keys().cloned().collect();
            scope.default_mode = default_modes.default.clone();
        }

        // validate that we have a default mode
        if let Option::None = default_mode {
            // if we fail to define the modes revert the mode information stored
            // in scope
            scope.modes = old_modes.clone();
            scope.default_mode = old_default_mode.clone();

            // we `unwrap` here because we do not expect vec to ever get an
            // empty vector (the default contains a single mode)
            let result: Result<()> =
                Err(err("exactly one mode must be the default")).with_range(&first_mode_span);
            errors.push(result.unwrap_err());
        }

        // validate that at least one mode allows the user to type keys
        if !modes
            .iter()
            .any(|(_, m)| m.whenNoBinding == WhenNoBinding::InsertCharacters)
        {
            match Err(err(
                "`whenNoBinding='insertCharacters'` must be set for at least one mode; \
                 otherwise the user cannot type",
            ))
            .with_range(&first_mode_span)
            {
                Ok(x) => x,
                Err(e) => {
                    // if we fail to define the modes revert the mode information stored
                    // in scope
                    scope.modes = old_modes.clone();
                    scope.default_mode = old_default_mode.clone();
                    errors.push(e);
                }
            }
        }

        // define expression related functions that need to know the set of available modes
        let all_modes_fn_data = scope.modes.clone();
        scope.engine.register_fn("all_modes", move || {
            all_modes_fn_data
                .iter()
                .map(|x| rhai::Dynamic::from(ImmutableString::from(x)))
                .collect::<rhai::Array>()
        });
        let not_modes_fn_data = scope.modes.clone();
        scope.engine.register_fn(
            "not_modes",
            move |x: rhai::Array| -> std::result::Result<rhai::Array, Box<EvalAltResult>> {
                let not_modes = x
                    .into_iter()
                    .map(|xi| xi.into_immutable_string())
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                let mut result = rhai::Array::new();
                for mode in &not_modes_fn_data {
                    if not_modes.iter().all(|x| x != mode) {
                        result.push(rhai::Dynamic::from(ImmutableString::from(mode)));
                    }
                }
                if result.len() == (&not_modes_fn_data).len() {
                    let mut bad_mode = None;
                    for mode in not_modes {
                        if (&not_modes_fn_data).iter().all(|x| x != mode) {
                            bad_mode = Some(mode);
                            break;
                        }
                    }
                    return Err(format!("mode `{}` does not exist", bad_mode.unwrap()).into());
                }
                return Ok(result);
            },
        );

        // add the implicit `capture` mode, it should not be known to functions above
        // (hence it being inserted after these functions)
        modes.insert(
            "capture".to_string(),
            Mode {
                name: "capture".to_string(),
                displayName: Some(TypedValue::Constant("".to_string())),
                default: false,
                highlight: TypedValue::Constant(ModeHighlight::NoHighlight),
                cursorShape: TypedValue::Constant(CursorShape::Underline),
                whenNoBinding: WhenNoBinding::InsertCharacters,
            },
        );

        if errors.len() > 0 {
            return Err(errors.into());
        }

        return Ok(Modes {
            map: modes,
            default: default_mode.unwrap(),
        });
    }

    pub fn get(&self, x: &str) -> Option<&Mode> {
        return self.map.get(x);
    }

    // helps to generated the `ignore` bindings when a mode doesn't allow the user to insert
    // characters
    fn ignore_character_bindings_helper(
        &self,
        mode: &str,        // the mode whose whenNoBinding we're looking up
        parent_mode: &str, // the mode we're writing bindings for (could be different because of the `UseMode` option)
        scope: &Scope,     // we need this to know what the default mode is
        result: &mut Vec<BindingOutput>,
    ) {
        return match &self.map.get(mode) {
            Some(Mode {
                whenNoBinding: WhenNoBinding::IgnoreCharacters,
                ..
            }) => Mode::create_ignore_characters(parent_mode, scope, result),
            Some(Mode {
                whenNoBinding: WhenNoBinding::InsertCharacters,
                ..
            }) => (),
            Some(Mode {
                whenNoBinding: WhenNoBinding::Run(_),
                ..
            }) => (),
            Some(Mode {
                whenNoBinding: WhenNoBinding::UseMode(fallback),
                ..
            }) => {
                Modes::ignore_character_bindings_helper(self, fallback, parent_mode, scope, result)
            }
            Option::None => (),
        };
    }

    pub(crate) fn ignore_character_bindings(&self, scope: &Scope) -> Vec<BindingOutput> {
        let mut result = Vec::new();
        for mode in self.map.keys() {
            Modes::ignore_character_bindings_helper(self, mode, mode, scope, &mut result);
        }
        return result;
    }

    // implements `whenNoBindings.useMode = "otherMode"`
    pub(crate) fn insert_implicit_mode_bindings(
        &self,
        bindings: &Vec<Binding>,
        hash: &[u8; 32],
        scope: &Scope,
        codes: &mut BindingCodes,
        key_bind: &mut Vec<BindingOutput>,
        warnings: &mut Vec<ParseError>,
    ) {
        // and keybindings to ignore characters if the mode (or its fallback) requests it
        key_bind.append(&mut self.ignore_character_bindings(scope)); // fallback bindings: these are the

        // and implicit keybindings for any fallback mode (ala `useMode`).
        let mut fallback_for: HashMap<String, Vec<&str>> = HashMap::new();
        for (_, mode) in &self.map {
            if let Mode {
                whenNoBinding: WhenNoBinding::UseMode(fallback_to),
                ..
            } = mode
            {
                fallback_for
                    .entry(fallback_to.clone())
                    .and_modify(|from| from.push(&mode.name))
                    .or_insert_with(|| vec![&mode.name]);
            }
        }

        for (id, bind) in bindings.iter().enumerate() {
            if bind.is_removal() {
                continue;
            }
            let mut implicit_modes = Vec::new();
            for mode in &bind.mode {
                if let Some(fallback_from) = fallback_for.get(mode) {
                    for from in fallback_from {
                        implicit_modes.push(String::from(*from));
                    }
                }
            }
            let mut implicit_bind = bind.clone();
            implicit_bind.mode = implicit_modes;
            implicit_bind.implicit = true;
            let mut output = match implicit_bind
                .outputs(id as i32, hash, &scope, false, None, codes, warnings)
            {
                Ok(x) => x,
                // silently ignore errors; these will be reported for the explicit bindings
                Err(_) => Vec::new(),
            };
            key_bind.append(&mut output);
        }
    }
}

impl Default for Modes {
    fn default() -> Self {
        return Modes {
            map: HashMap::from([(
                "default".to_string(),
                Mode {
                    name: "default".to_string(),
                    displayName: Some(TypedValue::Constant("".to_string())),
                    default: true,
                    highlight: TypedValue::Constant(ModeHighlight::default()),
                    cursorShape: TypedValue::Constant(CursorShape::default()),
                    whenNoBinding: WhenNoBinding::InsertCharacters,
                },
            )]),
            default: "default".to_string(),
        };
    }
}

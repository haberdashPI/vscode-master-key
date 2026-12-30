#[allow(unused_imports)]
use log::info;

use core::ops::Range;
use indexmap::IndexMap;
use lazy_static::lazy_static;
use regex::Regex;
use rhai::{CustomType, Dynamic, ImmutableString, TypeBuilder};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::convert::identity;
use std::iter::Iterator;
use toml::Spanned;
use wasm_bindgen::prelude::*;

pub mod command;
pub mod foreach;
pub mod prefix;
pub mod validation;

use crate::bind::command::{Command, CommandOutput, regularize_commands};
use crate::bind::prefix::{Prefix, PrefixInput};
use crate::bind::validation::{BindingReference, KeyBinding};
use crate::error::{ErrorContext, ParseError, Result, ResultVec, err};
use crate::expression::Scope;
use crate::expression::value::{Expanding, Expression, TypedValue, Value};
use crate::file::KeyFileResult;
use crate::resolve;
use crate::util::{Merging, Plural, Required, Resolving};
use crate::{err, note, wrn};

// `UNKNOWN_RANGE` serves as a sentinel value in cases where we must have a byte range
// but don't know what it is
pub const UNKNOWN_RANGE: core::ops::Range<usize> = usize::MIN..usize::MAX;

fn span_required_default<T>() -> Spanned<Required<T>> {
    return Spanned::new(UNKNOWN_RANGE, Required::DefaultValue);
}

fn span_plural_default<T>() -> Spanned<TypedValue<Plural<T>>>
where
    T: Serialize + std::fmt::Debug + Clone,
{
    return Spanned::new(UNKNOWN_RANGE, TypedValue::default());
}

//
// ================ `[[bind]]` parsing ================
//

// DESIGN NOTE: the rust code follows a pattern across several TOML-defined top level
// fields. There is a `[Type]Input` and `[Type]` object where `[Type]Input` contains useful
// information for generating error messages and may have partially defined fields. These
// are then merged/resolved with information from other sections of the parsed file and the
// final data is passed to a constructor for `[Type]`. This constructor will return `Err`
// objects if required fields are missing and the final result is in a format that is
// relatively ergonomic for accessing field values, because the values have already been
// validated

/// @bindingField bind
/// @description an actual keybinding; extends the schema used by VSCode's `keybindings.json`
/// @order 10
///
/// **Example**
///
/// ```toml
/// [[bind]]
/// doc.name = "←"
/// key = "h"
/// mode = "normal"
/// command = "cursorLeft"
/// ```
/// In the below field descriptions note that:
///
/// - ❗ denotes a required field.
/// - ⚡ denotes that a field can include runtime [expressions](/expressions/index)
///
/// ## Fields
///
#[allow(non_snake_case)]
#[derive(Deserialize, Clone, Debug)]
pub struct BindingInput {
    // implementation detail of `BindingInput`: this field should only be `Some` when used
    // as a part of an entry to `Define`. It is removed downstream using `without_id`.
    pub(crate) id: Option<Spanned<String>>,

    /// @forBindingField bind
    ///
    /// - ❗`key`: the
    ///   [keybinding](https://code.visualstudio.com/docs/getstarted/keybindings) that
    ///   triggers `command`.
    #[serde(default = "span_required_default")]
    pub key: Spanned<Required<KeyBinding>>,

    /// @forBindingField bind
    ///
    /// - ❗`command`: A string denoting the command to execute. This is a command defined by
    ///   VSCode or an extension thereof. See [finding commands](#finding-commands). This
    ///   field has special behavior when set to`runCommands` (see
    ///   [running multiple commands](#running-multiple-commands)). As in VSCode's
    ///   `keybindings.json`, prefixing a command name with `-` (e.g.
    ///   `"-workbench.action.togglePanel"`) removes an existing keybinding for that key and
    ///   command instead of binding a Master Key command. Removal bindings emit `key` and
    ///   `when` directly to `keybindings.json` without mode, prefix, or editor-focus
    ///   conditions.
    #[serde(default = "span_required_default")]
    pub command: Spanned<Required<TypedValue<String>>>,

    /// @forBindingField bind
    ///
    /// - ⚡ `args`: The arguments to directly pass to `command`. Args may include
    ///    runtime evaluated [expressions](/expressions/index).
    pub args: Option<Spanned<Value>>,

    /// @forBindingField bind
    ///
    /// - `when`: A [when clause](https://code.visualstudio.com/api/references/when-clause-contexts)
    ///   context under which the binding will be active. Also see Master Key's
    ///   [available contexts](#available-when-contexts)
    pub when: Option<Spanned<TypedValue<String>>>,
    /// @forBindingField bind
    ///
    /// - `mode`: The key mode (or modes) for which the binding is active. Can be a string
    ///   or an array of strings. The default mode is used when this field is not specified.
    ///   When using an [expression](/expressions/index) there are two available functions
    ///   of use here: [`all_modes`](/expressions/#read-time-evaluation) and
    ///   [`not_modes`](/expressions/#read-time-evaluation)
    pub mode: Option<Spanned<TypedValue<Plural<String>>>>,
    /// @forBindingField bind
    ///
    /// - `priority`: (default=0) The ordering of the keybinding relative to others when
    ///   inserted into `keybinding.json`; determines which bindings trigger for a given key
    ///   press. Higher priorities trigger over lower priorities because they are occur
    ///   later in `keybindings.json`. Bindings with same priority are follow the same order
    ///   as provided in the master key TOML file.
    pub priority: Option<Spanned<TypedValue<f64>>>,
    /// @forBindingField bind
    ///
    /// - `default`: the default values to use for fields, specified as
    ///    a string of the form <span v-pre>`{{bind.[name]}}`</span>.
    ///    See [`define`](/bindings/define) for more details.
    pub default: Option<Spanned<BindingReference>>,
    /// @forBindingField bind
    ///
    /// - `foreach`: Allows parametric definition of multiple keybindings, see
    ///   [`foreach` clauses](#foreach-clauses).
    #[serde(default)]
    pub foreach: Option<IndexMap<String, Vec<Spanned<Value>>>>,

    /// @forBindingField bind
    ///
    /// - `prefixes`: (default `prefixes.any=false`) expresses the allowed key sequences
    /// that can occur *before* this keybinding. Explicit prefixes listed here should be
    /// define elsewhere with a [`master-key.prefix`](/commands/prefix) command or they will
    /// raise an error. The value is an object with only one of the following three keys:
    ///   - `any`: when `true` any prefix defined elsewhere in the file is allowed before
    ///   the binding. This includes the implicit prefixes of any other keybinding. `false`
    ///   means no other key sequence can occur prior to this binding (this is the default
    ///   behavior).
    ///   - `anyOf`: A single string or an array of strings, each an allowed prefix.
    ///   - `allBut`: A single string or an array of strings; all prefixes *except* those
    ///      specified here are valid.
    pub prefixes: Option<Spanned<PrefixInput>>,

    /// @forBindingField bind
    ///
    /// - `finalKey`: (default=true, unless `master-key.prefix` is one of the
    ///   commands being run). Whether this key should clear any transient state
    ///   associated with the pending keybinding prefix. See
    ///   [`master-key.prefix`](/commands/prefix) for details.
    pub finalKey: Option<Spanned<TypedValue<bool>>>,

    /// @forBindingField bind
    ///
    /// - ⚡ `repeat` (default=0): The number of times to repeat the command; this can be a
    ///   runtime [expression](/expressions/index). This defaults to zero: one repeat means
    ///   the command is run twice. The most common use case here is to set this to
    ///   <span v-pre>`'{{(max(key.count, 1))-1}}'`</span> for a command that does not
    ///   accept a count value as an argument.
    repeat: Option<Spanned<TypedValue<i32>>>,

    // NOTE: these fields are documented in `define.rs`
    pub before: Option<Vec<Spanned<command::CommandInput>>>,
    pub after: Option<Vec<Spanned<command::CommandInput>>>,

    /// @forBindingField bind
    ///
    /// - `tags`: An array of strings used to characterize the behavior of the binding. They
    /// have no inherent meaning but are often used when filtering which commands in a call
    /// to [`master-key.replayFromHistory`](/commands/replayFromHistory) can be replayed.
    #[serde(default = "span_plural_default")]
    tags: Spanned<TypedValue<Plural<String>>>,

    /// @forBindingField bind
    ///
    /// - `doc`: Documentation for this keybinding. None of the fields of this object
    ///   impact the behavior of the keybinding, only the interactive documentation
    ///   features describing keybindings.
    doc: Option<BindingDocInput>,

    #[serde(flatten)]
    other_fields: HashMap<String, toml::Value>,
}

/// @forBindingField bind
/// @order 20
///
/// ## Finding Commands
///
/// You can find commands in a few ways:
///
/// - Find commands you want to use from the command palette, and click on the gear symbol
///   (`⚙︎`) to copy the command string to your clipboard
/// - Review the [list of built-in commands](https://code.visualstudio.com/api/references/commands)
/// - Run the command `Preferences: Open Default Keyboard Shortcuts (JSON)` to get a list of
///   built-in commands and extension commands already associated with a keybinding
///
/// Furthermore, you can also use:
///
/// - [Master Key Commands](/commands/index)
/// - [Selection Utility
///   Commands](https://haberdashpi.github.io/vscode-selection-utilities/)
///
/// Selection Utilities is a complimentary extension used extensively by the `Larkin`
/// preset.
///
/// ## Available `when` Contexts
///
/// Each keybinding can make use of any context defined in VSCode across any extension.
/// Master Key adds the follow contexts:
///
/// - `master-key.mode`: the current keybinding mode
/// - `master-key.count`: The current count, as defined by
///   [`master-key.updateCount`](/commands/updateCount)
/// - `master-key.captured`: The text currently captured by the most recent call to
///   [`master-key.captureKeys`](/commands/captureKeys).
/// - `master-key.prefix`: The currently active [keybinding prefix](/commands/prefix)
/// - `master-key.record`: **DEPRECATED** a boolean flag used to indicate when keys are marked for
///   recording
/// - `master-key.val.[name]`: the current value of a [defined
///   variable](/bindings/define#variable-definitions).
///

impl BindingInput {
    // removes `id` field, this field is an implementation detail and should only be present
    // as a part of a `Define` object.
    pub(crate) fn without_id(&self) -> Self {
        return BindingInput {
            id: None,
            before: self.before.clone(),
            after: self.after.clone(),
            command: self.command.clone(),
            args: self.args.clone(),
            key: self.key.clone(),
            when: self.when.clone(),
            mode: self.mode.clone(),
            priority: self.priority.clone(),
            default: self.default.clone(),
            foreach: self.foreach.clone(),
            prefixes: self.prefixes.clone(),
            finalKey: self.finalKey.clone(),
            repeat: self.repeat.clone(),
            tags: self.tags.clone(),
            doc: self.doc.clone(),
            other_fields: self.other_fields.clone(),
        };
    }

    // it is not an error to include additional fields; this makes parsing forwards
    // compatible so long as the file `version` is non-breaking
    pub(crate) fn check_other_fields(&self, warnings: &mut Vec<ParseError>) {
        // warning about unknown fields
        for (key, _) in &self.other_fields {
            let err: Result<()> = Err(wrn!(
                "The field `{}` is unrecognized and will be ignored",
                key,
            ));
            warnings.push(err.unwrap_err());
        }

        self.doc.as_ref().map(|d| d.check_other_fields(warnings));
    }
}

// see `util.rs`
impl Merging for BindingInput {
    fn coalesce(self, new: Self) -> Self {
        return new;
    }
    fn merge(self, y: Self) -> Self {
        let tags = self.tags.coalesce(y.tags);
        BindingInput {
            id: y.id,
            command: self.command.coalesce(y.command),
            before: self.before.coalesce(y.before),
            after: self.after.coalesce(y.after),
            args: self.args.merge(y.args),
            key: self.key.coalesce(y.key),
            when: self.when.coalesce(y.when),
            mode: self.mode.coalesce(y.mode),
            priority: self.priority.coalesce(y.priority),
            default: self.default.coalesce(y.default),
            foreach: if y.foreach.is_none() {
                self.foreach
            } else {
                y.foreach
            },
            prefixes: self.prefixes.coalesce(y.prefixes),
            finalKey: self.finalKey.coalesce(y.finalKey),
            repeat: self.repeat.coalesce(y.repeat),
            tags: tags,
            doc: self.doc.merge(y.doc),
            other_fields: y.other_fields,
        }
    }
}

// see `value.rs`
impl Expanding for BindingInput {
    fn is_constant(&self) -> bool {
        [
            self.command.is_constant(),
            self.args.is_constant(),
            self.key.is_constant(),
            self.when.is_constant(),
            self.mode.is_constant(),
            self.priority.is_constant(),
            self.default.is_constant(),
            self.foreach.is_constant(),
            self.prefixes.is_constant(),
            self.finalKey.is_constant(),
            self.repeat.is_constant(),
            self.tags.is_constant(),
            self.doc.is_constant(),
        ]
        .into_iter()
        .all(identity)
    }
    fn map_expressions<F>(self, f: &mut F) -> ResultVec<Self>
    where
        F: FnMut(Expression) -> Result<Value>,
    {
        let mut errors = Vec::new();
        let result = BindingInput {
            id: self.id,
            before: self.before.map_expressions(f).unwrap_or_else(|mut e| {
                errors.append(&mut e.errors);
                None
            }),
            after: self.after.map_expressions(f).unwrap_or_else(|mut e| {
                errors.append(&mut e.errors);
                None
            }),
            foreach: self.foreach.map_expressions(f).unwrap_or_else(|mut e| {
                errors.append(&mut e.errors);
                None
            }),
            command: self.command.map_expressions(f).unwrap_or_else(|mut e| {
                errors.append(&mut e.errors);
                Spanned::new(UNKNOWN_RANGE, Required::DefaultValue)
            }),
            args: self.args.map_expressions(f).unwrap_or_else(|mut e| {
                errors.append(&mut e.errors);
                None
            }),
            key: self.key.map_expressions(f).unwrap_or_else(|mut e| {
                errors.append(&mut e.errors);
                Spanned::new(UNKNOWN_RANGE, Required::DefaultValue)
            }),
            when: self.when.map_expressions(f).unwrap_or_else(|mut e| {
                errors.append(&mut e.errors);
                None
            }),
            mode: self.mode.map_expressions(f).unwrap_or_else(|mut e| {
                errors.append(&mut e.errors);
                None
            }),
            priority: self.priority.map_expressions(f).unwrap_or_else(|mut e| {
                errors.append(&mut e.errors);
                None
            }),
            default: self.default.map_expressions(f).unwrap_or_else(|mut e| {
                errors.append(&mut e.errors);
                None
            }),
            prefixes: self.prefixes.map_expressions(f).unwrap_or_else(|mut e| {
                errors.append(&mut e.errors);
                None
            }),
            finalKey: self.finalKey.map_expressions(f).unwrap_or_else(|mut e| {
                errors.append(&mut e.errors);
                None
            }),
            repeat: self.repeat.map_expressions(f).unwrap_or_else(|mut e| {
                errors.append(&mut e.errors);
                None
            }),
            tags: self.tags.map_expressions(f).unwrap_or_else(|mut e| {
                errors.append(&mut e.errors);
                Spanned::new(UNKNOWN_RANGE, TypedValue::default())
            }),
            doc: self.doc.map_expressions(f).unwrap_or_else(|mut e| {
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

//
// ---------------- `bind.doc` parsing ----------------
//

#[allow(non_snake_case)]
#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct BindingDocInput {
    /// @forBindingField bind
    /// @order 10
    ///
    /// ## Documentation
    ///
    /// The documentation object `bind.doc` is composed of the following fields
    ///
    /// - `name`: (default='' unless binding is a prefix) A very brief description for the
    ///   command; this must fit in the visual documentation of keybindings so it shouldn't
    ///   be much longer than five characters for most keys. Favor unicode symbols such as
    ///   →/← over text like left/right. For bindings that include
    ///   [`master-key.prefix`](/commands/prefix) `name` defaults to `prefix`. This ensures
    ///   that all key prefixes show up in documentation, thereby maintaining visibility of
    ///   the suffixes' documentation.
    #[serde(default)]
    pub name: Option<Spanned<TypedValue<String>>>,

    /// @forBindingField bind
    /// @order 10
    ///
    /// - `description`: (default='') A sentence or two about the command. Save more detailed descriptions
    ///   for the comments around your keybindings: the keybinding file is a literate
    ///   document and all users can see these comments when reviewing the textual documentation.
    #[serde(default)]
    pub description: Option<Spanned<TypedValue<String>>>,
    /// @forBindingField bind
    /// @order 10
    ///
    /// - `hideInPalette/hideInDocs`: (default=false) whether to show the keys in the
    ///   sidebar suggestions and the documentation. Note that if the `name` of a key is not
    ///   defined it does not show up in the palette or documentation.
    #[serde(default)]
    pub hideInPalette: Option<Spanned<TypedValue<bool>>>,
    #[serde(default)]
    pub hideInDocs: Option<Spanned<TypedValue<bool>>>,

    /// @forBindingField bind
    /// @order 10
    ///
    /// - `combined.name/combined.key/combined.description`: in the suggestion palette and
    ///   textual documentation, keys that have the same `combined.name` will be
    ///   represented as a single entry, using the `combined.key` and `combined.description`
    ///   instead of `key` and `description`. The `combined.key` for a multi-key sequence
    ///   should only include the suffix key. You need only define `combined.key` and
    ///   `combined.description` once across keys that share the same `combined.name`
    ///   entry.
    #[serde(default)]
    pub combined: Option<CombinedBindingDocInput>,

    /// @forBindingField bind
    /// @order 10
    ///
    /// - `kind`: The broad cagegory of commands this binding falls under. There should
    ///   be no more than 4-5 of these. Each `kind` here should have a corresponding
    ///   entry in the top-level [`kind`](/bindings/kind) array.
    #[serde(default)]
    pub kind: Option<Spanned<TypedValue<String>>>,

    #[serde(flatten)]
    other_fields: HashMap<String, toml::Value>,
}

#[allow(non_snake_case)]
#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct CombinedBindingDocInput {
    #[serde(default)]
    pub name: Option<Spanned<TypedValue<String>>>,
    #[serde(default)]
    pub key: Option<Spanned<TypedValue<String>>>,
    #[serde(default)]
    pub description: Option<Spanned<TypedValue<String>>>,

    #[serde(flatten)]
    other_fields: HashMap<String, toml::Value>,
}

impl BindingDocInput {
    pub(crate) fn check_other_fields(&self, warnings: &mut Vec<ParseError>) {
        // warning about unknown fields
        for (key, _) in &self.other_fields {
            let err: Result<()> = Err(wrn!(
                "The field `{}` is unrecognized and will be ignored",
                key,
            ));
            warnings.push(err.unwrap_err());
        }

        self.combined
            .as_ref()
            .map(|c| c.check_other_fields(warnings));
    }
}

impl CombinedBindingDocInput {
    pub(crate) fn check_other_fields(&self, warnings: &mut Vec<ParseError>) {
        // warning about unknown fields
        for (key, _) in &self.other_fields {
            let err: Result<()> = Err(wrn!(
                "The field `{}` is unrecognized and will be ignored",
                key,
            ));
            warnings.push(err.unwrap_err());
        }
    }
}

impl Merging for BindingDocInput {
    fn coalesce(self, new: Self) -> Self {
        return new;
    }
    fn merge(self, y: Self) -> Self {
        BindingDocInput {
            name: self.name.coalesce(y.name),
            description: self.description.coalesce(y.description),
            hideInPalette: self.hideInPalette.coalesce(y.hideInPalette),
            hideInDocs: self.hideInDocs.coalesce(y.hideInDocs),
            combined: self.combined.merge(y.combined),
            kind: self.kind.coalesce(y.kind),
            other_fields: y.other_fields,
        }
    }
}

// this code is only covered by KeyFileResult which is run during integration tests
#[cfg_attr(coverage_nightly, coverage(off))]
impl Merging for CombinedBindingDocInput {
    fn coalesce(self, new: Self) -> Self {
        return new;
    }

    fn merge(self, y: Self) -> Self {
        CombinedBindingDocInput {
            name: self.name.coalesce(y.name),
            key: self.key.coalesce(y.key),
            description: self.description.coalesce(y.description),
            other_fields: y.other_fields,
        }
    }
}

impl Expanding for BindingDocInput {
    fn is_constant(&self) -> bool {
        return self.name.is_constant()
            && self.description.is_constant()
            && self.hideInPalette.is_constant()
            && self.hideInDocs.is_constant()
            && self.combined.is_constant()
            && self.kind.is_constant();
    }
    fn map_expressions<F>(self, f: &mut F) -> ResultVec<Self>
    where
        Self: Sized,
        F: FnMut(Expression) -> Result<Value>,
    {
        let mut errors = Vec::new();
        let result = BindingDocInput {
            name: self.name.map_expressions(f).unwrap_or_else(|mut e| {
                errors.append(&mut e.errors);
                None
            }),
            description: self.description.map_expressions(f).unwrap_or_else(|mut e| {
                errors.append(&mut e.errors);
                None
            }),
            hideInPalette: self
                .hideInPalette
                .map_expressions(f)
                .unwrap_or_else(|mut e| {
                    errors.append(&mut e.errors);
                    None
                }),
            hideInDocs: self.hideInDocs.map_expressions(f).unwrap_or_else(|mut e| {
                errors.append(&mut e.errors);
                None
            }),
            combined: self.combined.map_expressions(f).unwrap_or_else(|mut e| {
                errors.append(&mut e.errors);
                None
            }),
            kind: self.kind.map_expressions(f).unwrap_or_else(|mut e| {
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

impl Expanding for CombinedBindingDocInput {
    fn is_constant(&self) -> bool {
        return self.name.is_constant() && self.key.is_constant() && self.description.is_constant();
    }

    fn map_expressions<F>(self, f: &mut F) -> ResultVec<Self>
    where
        Self: Sized,
        F: FnMut(Expression) -> Result<Value>,
    {
        let mut errors = Vec::new();
        let result = CombinedBindingDocInput {
            name: self.name.map_expressions(f).unwrap_or_else(|mut e| {
                errors.append(&mut e.errors);
                None
            }),
            key: self.key.map_expressions(f).unwrap_or_else(|mut e| {
                errors.append(&mut e.errors);
                None
            }),
            description: self.description.map_expressions(f).unwrap_or_else(|mut e| {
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

//
// ================ Legacy `[[bind]]` warnings ================
//

// tracks fields that used to exist in [[bind]] in file format 1.0 so that we can generate
// more specific warnings for the user
#[allow(non_snake_case)]
#[derive(Deserialize, Clone, Debug)]
pub struct LegacyBindingInput {
    computedArgs: Option<Spanned<toml::Value>>,
    path: Option<Spanned<toml::Value>>,
    mode: Option<Spanned<Plural<String>>>, // to check for `!` prefixed mode names etc...
    name: Option<Spanned<toml::Value>>,
    description: Option<Spanned<toml::Value>>,
    kind: Option<Spanned<toml::Value>>,
    hideInPalette: Option<Spanned<toml::Value>>,
    hideInDocs: Option<Spanned<toml::Value>>,
    combinedName: Option<Spanned<toml::Value>>,
    combinedDescription: Option<Spanned<toml::Value>>,
    combinedKey: Option<Spanned<toml::Value>>,
    resetTransient: Option<Spanned<toml::Value>>,
}

impl LegacyBindingInput {
    pub(crate) fn check(&self) -> ResultVec<()> {
        let mut errors = Vec::new();
        if let Some(spanned) = &self.computedArgs {
            let err: Result<()> = Err(wrn!(
                "`computedArgs` is no longer used in the 2.0 format; replace \
                  `computedArgs.f = \"x+1\"` with `args.f = '{}'`",
                "{{x+1}}"
            ))
            .with_range(&spanned.span());
            errors.push(err.unwrap_err());
        }

        if let Some(spanned) = &self.path {
            let err: Result<()> = Err(wrn!(
                "`path` no longer exists in the 2.0 format; replace \
                `path` with `default` and review changes in documentation",
            ))
            .with_range(&spanned.span());
            errors.push(err.unwrap_err())
        }

        if let Some(spanned) = &self.mode {
            let span = spanned.span().clone();
            let Plural(modes) = spanned.as_ref().clone();
            if modes.iter().any(|s| s.starts_with("!")) {
                let err: Result<()> = Err(wrn!(
                    "file format 2.0 does not support excluding modes using \
                    `!mode_name`, use an expression like `{}` instead",
                    "{{not_modes([\"mode_name\"])}}"
                ))
                .with_range(&span);
                errors.push(err.unwrap_err())
            }

            if modes.len() == 0 {
                let err: Result<()> = Err(wrn!(
                    "2.0 does not use an empty array to indicate all modes are valid for \
                    a keybinding; use the expression `{}` instead",
                    "{{all_modes()}}"
                ))
                .with_range(&span);
                errors.push(err.unwrap_err())
            }
        }

        if let Some(spanned) = &self.name {
            let err: Result<()> = Err(wrn!(
                "`name` no longer exists in the 2.0 format; replace \
                `name` with `doc.name`",
            ))
            .with_range(&spanned.span());
            errors.push(err.unwrap_err())
        }
        if let Some(spanned) = &self.description {
            let err: Result<()> = Err(wrn!(
                "`description` no longer exists in the 2.0 format; replace \
                `description` with `doc.description`",
            ))
            .with_range(&spanned.span());
            errors.push(err.unwrap_err())
        }
        if let Some(spanned) = &self.kind {
            let err: Result<()> = Err(wrn!(
                "`kind` no longer exists in the 2.0 format; replace \
                `kind` with `doc.kind`",
            ))
            .with_range(&spanned.span());
            errors.push(err.unwrap_err())
        }
        if let Some(spanned) = &self.hideInPalette {
            let err: Result<()> = Err(wrn!(
                "`hideInPalette` no longer exists in the 2.0 format; replace \
                `hideInPalette` with `doc.hideInPalette`",
            ))
            .with_range(&spanned.span());
            errors.push(err.unwrap_err())
        }
        if let Some(spanned) = &self.hideInDocs {
            let err: Result<()> = Err(wrn!(
                "`hideInDocs` no longer exists in the 2.0 format; replace \
                `hideInDocs` with `doc.hideInDocs`",
            ))
            .with_range(&spanned.span());
            errors.push(err.unwrap_err())
        }

        if let Some(spanned) = &self.combinedName {
            let err: Result<()> = Err(wrn!(
                "`combinedName` no longer exists in the 2.0 format; replace \
                `combinedName` with `doc.combeind.name`",
            ))
            .with_range(&spanned.span());
            errors.push(err.unwrap_err())
        }
        if let Some(spanned) = &self.combinedDescription {
            let err: Result<()> = Err(wrn!(
                "`combinedDescription` no longer exists in the 2.0 format; replace \
                `combinedDescription` with `doc.combeind.description`",
            ))
            .with_range(&spanned.span());
            errors.push(err.unwrap_err())
        }
        if let Some(spanned) = &self.combinedKey {
            let err: Result<()> = Err(wrn!(
                "`combinedKey` no longer exists in the 2.0 format; replace \
                `combinedKey` with `doc.combeind.key`",
            ))
            .with_range(&spanned.span());
            errors.push(err.unwrap_err())
        }

        if let Some(spanned) = &self.resetTransient {
            let err: Result<()> = Err(wrn!(
                "`resetTransient` no longer exists in the 2.0 format; replace \
                `resetTransient` with `finalKey`",
            ))
            .with_range(&spanned.span());
            errors.push(err.unwrap_err())
        }

        if errors.len() > 0 {
            return Err(errors.into());
        } else {
            return Ok(());
        }
    }
}

//
// ================ `[[bind]]` object ================
//

#[derive(Clone, Debug, Serialize)]
#[allow(non_snake_case)]
#[wasm_bindgen(getter_with_clone)]
pub struct Binding {
    // the `section` of a binding is computed using `assign_binding_headings` in `docs.rs`
    // this value is initially empty
    pub section: Option<BindSection>,
    pub key: Vec<String>,
    pub(crate) commands: Vec<Command>,
    pub when: Option<String>,
    pub mode: Vec<String>,
    pub priority: f64,
    pub(crate) prefixes: Prefix,
    pub finalKey: bool,
    pub(crate) repeat: TypedValue<i32>,
    pub tags: Vec<String>,
    pub doc: BindingDoc,
    pub(crate) implicit: bool,
}

#[derive(Clone, Debug, Serialize)]
#[wasm_bindgen(getter_with_clone)]
pub struct BindSection {
    pub names: Vec<String>,
    pub index: i32,
}

pub const TEXT_FOCUS_CONDITION: &str = "(editorTextFocus && !suggestionWidgetVisible)";

lazy_static! {
    static ref WHITESPACE: Regex = Regex::new(r"\s+").unwrap();
    static ref KEY_WITH_MODIFIER: Regex = Regex::new(r"(?i)Ctrl|Alt|Cmd|Win|Meta").unwrap();
}

impl Binding {
    // returns true when this binding removes a keybinding using VSCode's `-` command prefix
    pub(crate) fn is_removal(&self) -> bool {
        self.commands.len() == 1 && self.commands[0].command.starts_with('-')
    }

    // compute value of `repeat` field, after resolving any `expression` contained in it
    pub fn repeat(&self, scope: &mut Scope) -> ResultVec<i32> {
        return scope
            .expand(&self.repeat.clone())?
            .resolve("`repeat`", scope);
    }

    // partial resolution of the commands of a binding: the arguments are not resolved (this
    // happens at the last possible moment),
    // - we ensure that the command *name* is defined at this point
    // - we flatten any static calls to `runCommands` into a list of commands; it is
    //   possible, though unlikely, that an expression dynamically defines a call to
    //   `runCommands`, so this expansion may not be complete.
    // - we validate `finalKey` (since this validation depends on whether the
    //   command `master-key.prefix` is executed by the command or one of the subcommands in
    //   `runCommands`)
    pub fn commands(&self, scope: &mut Scope) -> ResultVec<Vec<Command>> {
        // resolve the name of the commands
        let mut commands = scope.expand(&self.commands)?;
        for _ in 1..10 {
            if commands.is_constant() {
                break;
            } else {
                commands = scope.expand(&commands)?;
            }
        }
        commands.require_constant()?;

        // regularize the command as far as we can in this 'static' context
        let mut regular_commands = Vec::new();
        for command in commands {
            let mut warnings = Vec::new();
            let mut sub_commands = regularize_commands(&command, scope, &mut warnings)?;
            regular_commands.append(&mut sub_commands)
        }

        let commands: Vec<_> = regular_commands
            .into_iter()
            .filter(|x| !bool::from(x.skipWhen.clone()))
            .collect();

        // finalKey validation
        let has_prefix = commands.iter().any(|c| c.command == "master-key.prefix");
        #[allow(non_snake_case)]
        if has_prefix && self.finalKey {
            return Err(err(
                "`finalKey` must be `false` when `master-key.prefix` is run",
            ))?;
        }

        return Ok(commands);
    }

    // given parsed input, generate a new, resolved `Binding`, posting any warnings to
    // `warnings`. `scope` provides info needed for validation
    pub(crate) fn new(
        input: BindingInput,
        scope: &mut Scope,
        warnings: &mut Vec<ParseError>,
    ) -> ResultVec<Self> {
        let mut errors = Vec::new();

        let mut commands = regularize_commands(&input, scope, warnings)?;

        // before/after expansion
        if let Some(before) = input.before.clone() {
            match before.resolve("before", scope) {
                Err(mut e) => {
                    errors.append(&mut e.errors);
                }
                Ok(mut before) => {
                    before.append(&mut commands);
                    commands = before;
                }
            };
        }
        if let Some(after) = input.after.clone() {
            match after.resolve("after", scope) {
                Err(mut e) => {
                    errors.append(&mut e.errors);
                }
                Ok(mut after) => commands.append(&mut after),
            }
        }

        // are there other fields, not defined by the spec?
        input.check_other_fields(warnings);

        // id validation
        if let Some(_) = input.id {
            return Err(err("`id` field is reserved"))?;
        }

        // foreach validation: `foreach` should have been expanded before calling this
        // method
        if let Some(_) = input.foreach {
            // we do not expect this to ever happen, `expand_foreach`
            // should always be executed before `new`
            panic!("`foreach` included unresolved variables"); // LCOV_EXCL_LINE
        }

        // check whether this is a VSCode keybinding removal (`command` prefixed with `-`)
        let is_removal = commands.len() == 1 && commands[0].command.starts_with('-');
        if is_removal && commands[0].command == "-" {
            return Err(err!(
                "Removal command `-` must specify a command name after `-`"
            ))
            .with_range(&input.command.span())?;
        }

        // finalKey validation
        let has_prefix = commands.iter().any(|c| c.command == "master-key.prefix");
        let final_key_result: Option<bool> = resolve!(input, finalKey, scope)?;
        #[allow(non_snake_case)]
        let finalKey = final_key_result.unwrap_or(!has_prefix);
        if has_prefix && finalKey {
            return Err(err(
                "`finalKey` must be `false` when `master-key.prefix` is run",
            ))?;
        }

        // mode validation
        if is_removal && input.mode.is_some() {
            let mode_span = input.mode.as_ref().unwrap().span().clone();
            let err: Result<()> = Err(wrn!(
                "`mode` has no effect on removal bindings (commands prefixed with `-`) \
                 and will be ignored"
            ))
            .with_range(&mode_span);
            warnings.push(err.unwrap_err());
        }
        let (mode_span, mode) = match input.mode {
            Some(ref mode) => (mode.span().clone(), mode.clone().resolve("mode", scope)?),
            Option::None => (UNKNOWN_RANGE, vec![scope.default_mode.clone()]),
        };
        // NOTE: capture is an automated mode, it shouldn't usually be used,
        // but some special keys (e.g. escape) may want to define a command for it
        let undefined_modes: Vec<_> = mode
            .iter()
            .filter(|x| !scope.modes.contains(x.as_str()) && x.as_str() != "capture")
            .collect();
        if undefined_modes.len() > 0 {
            return Err(err!(
                "Undefined mode(s): {}",
                undefined_modes
                    .iter()
                    .map(|x| x.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
            .with_range(&mode_span)?;
        }

        // resolve the keybinding
        let key_string: String = resolve!(input, key, scope)?;
        let key: Vec<_> = WHITESPACE.split(&key_string).map(String::from).collect();
        let mut when: Option<String> = resolve!(input, when, scope)?;

        // require that bare keybindings (those without a modifier key) be specific to
        // `textEditorFocus` by adding text focus if the binding doesn't have a modifier, we
        // cannot expect reliable behavior outside of a editor window for such binding.
        // Removal bindings (`-` prefix) emit `when` verbatim so VSCode can match and
        // remove the target keybinding.
        let has_modifier = KEY_WITH_MODIFIER.is_match(&key[0]);
        when = if !is_removal && !has_modifier {
            if let Some(w) = when {
                Some(format!("({}) && {TEXT_FOCUS_CONDITION}", w))
            } else {
                Some(TEXT_FOCUS_CONDITION.to_string())
            }
        } else {
            when
        };

        // resolve all keys to appropriate types
        let result = Binding {
            section: None,
            commands: commands,
            key,
            when,
            mode,
            priority: resolve!(input, priority, scope)?,
            prefixes: resolve!(input, prefixes, scope)?,
            finalKey,
            implicit: false,
            repeat: resolve!(input, repeat, scope)?,
            tags: resolve!(input, tags, scope)?,
            doc: match input.doc {
                Some(x) => BindingDoc::new(x, has_prefix, scope)?,
                Option::None => BindingDoc::default(),
            },
        };

        return Ok(result);
    }

    // given a list of bindings and their spans (for error reporting)
    // - validate the prefixes and return an `Err` as needed
    // - expand prefixes specified using `Any`, `AllBut` to a concrete list of prefixes
    pub(crate) fn resolve_prefixes(
        mut binds: Vec<Binding>,
        spans: &Vec<Range<usize>>,
    ) -> ResultVec<Vec<Binding>> {
        let mut errors = Vec::new();

        let mut all_prefixes_to_spans = HashMap::new();
        let mut implicit_prefixes = HashSet::new();
        all_prefixes_to_spans.insert("".to_string(), UNKNOWN_RANGE);
        implicit_prefixes.insert("".to_string());
        let empty_vec = vec![];
        for (bind, span) in binds.iter().zip(spans) {
            if bind.is_removal() {
                continue;
            }
            let explicit_prefixes = match &bind.prefixes {
                Prefix::Any(false) => &empty_vec,
                Prefix::AnyOf(x) => x,
                // the other types will be resolved below when we know what all of the other
                // prefixes are
                _ => continue,
            };
            let offset = if bind
                .commands
                .iter()
                .any(|c| c.command == "master-key.prefix")
            {
                0
            } else {
                1
            };
            if explicit_prefixes.len() > 0 {
                for p in explicit_prefixes {
                    let explicit_items: Vec<_> = WHITESPACE.split(&p).collect();
                    let explicit_len = explicit_items.len();
                    let seq = explicit_items
                        .into_iter()
                        .chain(bind.key.iter().map(String::as_str));
                    let prefixes = list_prefixes(seq);
                    let mut prefix_index = 0;
                    for s in prefixes[0..(prefixes.len() - offset)].iter() {
                        // if the first listed prefix is "" we need to skip it when joining
                        // (e.g. to avoid ["", "g"] becoming " g")
                        let joined = if let Some(x) = s.first()
                            && x.len() == 0
                        {
                            s[1..].join(" ")
                        } else {
                            s.join(" ")
                        };
                        if prefix_index >= explicit_len {
                            implicit_prefixes.insert(joined.clone());
                        }
                        all_prefixes_to_spans.insert(joined, span.clone());
                        prefix_index += 1;
                    }
                }
            } else {
                let prefixes = list_prefixes(bind.key.iter().map(String::as_str));
                for s in prefixes[0..(prefixes.len() - offset)].iter() {
                    let joined = s.join(" ");
                    all_prefixes_to_spans.insert(joined.clone(), span.clone());
                    implicit_prefixes.insert(joined);
                }
            };
        }

        // check the prefixes; are there any explicit prefixes (defined by `AnyOf`) that
        // aren't defined elsewhere (via `key`?); this is is an error
        let bad_prefixes: Vec<_> = all_prefixes_to_spans
            .iter()
            .filter(|(k, _)| !implicit_prefixes.contains(k.as_str()))
            .collect();
        for (k, v) in bad_prefixes {
            let error: Result<()> = Err(err!("Prefix undefined: {k}")).with_range(v);
            errors.push(error.unwrap_err());
        }

        let all_prefixes: HashSet<_> = all_prefixes_to_spans.into_keys().collect();
        let mut all_sorted_prefixes: Vec<_> = all_prefixes.iter().map(String::from).collect();
        all_sorted_prefixes.sort();

        // expand all explicit prefix definitions that are defined by the entire set
        // of prefixes defined elsewhere (Any(true) and AllBut(...))
        for (bind, span) in binds.iter_mut().zip(spans.iter()) {
            if bind.is_removal() {
                continue;
            }
            bind.prefixes = match &bind.prefixes {
                Prefix::Any(true) => Prefix::AnyOf(all_sorted_prefixes.clone()),
                Prefix::Any(false) => Prefix::AnyOf(vec!["".to_string()]),
                Prefix::AllBut(x) => {
                    let x_set: HashSet<_> = x.iter().map(String::from).collect();
                    let selected = all_prefixes.difference(&x_set);
                    let undefined = x_set.difference(&all_prefixes);
                    let undefined_str = undefined
                        .map(|x| format!("`{x}`"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    if undefined_str.len() > 0 {
                        let error: Result<()> =
                            Err(err!("Prefix(es) undefined: {undefined_str}")).with_range(span);

                        errors.push(error.unwrap_err());
                    }
                    let mut subset: Vec<_> = selected.map(|x| x.to_owned()).collect();
                    subset.sort();
                    Prefix::AnyOf(subset)
                }
                other @ _ => other.clone(),
            }
        }
        if errors.len() > 0 {
            return Err(errors.into());
        } else {
            return Ok(binds);
        }
    }
}
//
// ---------------- `bind.doc` object ----------------
//

#[derive(Clone, Debug, Serialize, Default, CustomType)]
#[allow(non_snake_case)]
#[wasm_bindgen(getter_with_clone)]
pub struct BindingDoc {
    pub name: String,
    pub description: String,
    pub hideInPalette: bool,
    pub hideInDocs: bool,
    pub combined: Option<CombinedBindingDoc>,
    pub kind: Option<String>,
}

#[derive(Clone, Debug, Serialize, Default, CustomType)]
#[allow(non_snake_case)]
#[wasm_bindgen(getter_with_clone)]
pub struct CombinedBindingDoc {
    pub name: String,
    pub key: String,
    pub description: String,
}

#[wasm_bindgen]
impl BindingDoc {
    pub(crate) fn new(
        input: BindingDocInput,
        has_prefix: bool, // we fill in the docs for automated prefixes
        scope: &mut Scope,
    ) -> ResultVec<Self> {
        // kind validation
        let kind_span = input.kind.as_ref().map(|x| x.span());
        let kind: Option<String> = resolve!(input, kind, scope)?;
        if let Some(k) = &kind {
            if !scope.kinds.contains(k) {
                return Err(err!("Undefined kind `{}`", k)).with_range(&kind_span.unwrap())?;
            }
        };

        let name: String = resolve!(input, name, scope)?;
        return Ok(BindingDoc {
            // automated prefixes are generated for bindings like `g g`
            // we don't want to the `g` prefix to be invisible in documentation
            // outputs so we give it a generic name.
            name: if name.is_empty() && has_prefix {
                "prefix".to_string()
            } else {
                name
            },
            description: resolve!(input, description, scope)?,
            hideInPalette: resolve!(input, hideInPalette, scope)?,
            hideInDocs: resolve!(input, hideInDocs, scope)?,
            combined: match input.combined {
                Some(x) => Some(CombinedBindingDoc::new(x, scope)?),
                Option::None => None,
            },

            kind,
        });
    }
}

#[wasm_bindgen]
impl CombinedBindingDoc {
    pub(crate) fn new(input: CombinedBindingDocInput, scope: &mut Scope) -> ResultVec<Self> {
        return Ok(CombinedBindingDoc {
            name: resolve!(input, name, scope)?,
            key: resolve!(input, key, scope)?,
            description: resolve!(input, description, scope)?,
        });
    }
}

//
// ================ `[[bind]]` output to keybinding.json ================
//

// The `Binding` objects are serialized separately (in globalState) and loaded into memory
// when the extension loads. To associate each with a keybinding we serialize an associated
// `KeyBinding` object that makes a call to `master-key.do`; `do` then looks up the right
// `Binding` object based on the `command_id` field of `KeyBinding`

// object is a valid JSON object to store in `keybinding.json`; extra metadata is
// stored in the arguments of `master-key.do`
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "command")]
pub enum BindingOutput {
    #[serde(rename = "master-key.do")]
    Do {
        key: String,
        when: Option<String>,
        args: BindingOutputArgs,
    },
    #[serde(rename = "master-key.prefix")]
    Prefix {
        key: String,
        when: Option<String>,
        args: PrefixArgs,
    },
    #[serde(rename = "master-key.ignore")]
    Ignore { key: String, when: Option<String> },
    #[serde(untagged)]
    Remove {
        command: String,
        key: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        when: Option<String>,
    },
}

// the priority of a binding determines how it will be sorted in `keybindings.json`
impl BindingOutput {
    pub fn cmp_priority(&self, other: &Self) -> std::cmp::Ordering {
        return match (self, other) {
            (
                Self::Do {
                    args:
                        BindingOutputArgs {
                            priority: a,
                            implicit: implicit_a,
                            ..
                        },
                    ..
                },
                Self::Do {
                    args:
                        BindingOutputArgs {
                            priority: b,
                            implicit: implicit_b,
                            ..
                        },
                    ..
                },
            ) => {
                // implicit bindings always coming lower in priority than explicit bindings
                if implicit_a == implicit_b {
                    f64::total_cmp(a, b)
                } else {
                    implicit_b.cmp(implicit_a)
                }
            }
            (
                Self::Prefix {
                    args: PrefixArgs { priority: a, .. },
                    ..
                },
                Self::Prefix {
                    args: PrefixArgs { priority: b, .. },
                    ..
                },
            ) => f64::total_cmp(a, b),
            (Self::Ignore { .. }, Self::Ignore { .. }) => std::cmp::Ordering::Equal,
            (Self::Remove { .. }, Self::Remove { .. }) => std::cmp::Ordering::Equal,
            (Self::Remove { .. }, _) => std::cmp::Ordering::Less,
            (_, Self::Remove { .. }) => std::cmp::Ordering::Greater,
            (Self::Prefix { .. }, Self::Do { .. }) => std::cmp::Ordering::Less,
            (Self::Do { .. }, Self::Prefix { .. }) => std::cmp::Ordering::Greater,
            (Self::Ignore { .. }, _) => std::cmp::Ordering::Less,
            (_, Self::Ignore { .. }) => std::cmp::Ordering::Greater,
        };
    }
}

pub trait KeyId {
    fn key_id(&self) -> i32;
}

impl KeyId for BindingOutputArgs {
    fn key_id(&self) -> i32 {
        return self.key_id;
    }
}

impl KeyId for PrefixArgs {
    fn key_id(&self) -> i32 {
        return self.key_id;
    }
}

impl KeyId for BindingOutput {
    fn key_id(&self) -> i32 {
        match self {
            BindingOutput::Do { args, .. } => args.key_id(),
            BindingOutput::Prefix { args, .. } => args.key_id(),
            BindingOutput::Ignore { .. } => -1,
            BindingOutput::Remove { .. } => -1,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct BindingOutputArgs {
    // this uniquely identifies the key sequence used pressed for this binding
    // (used by nested calls to `master-key.prefix`)
    pub(crate) key_id: i32,
    // this uniquely identified the key sequence / mode for this binding
    pub(crate) prefix_id: i32,
    // this identifies the prefix that should be present prior to this key press
    // (which is also encoded in the when clause for this binding)
    pub(crate) old_prefix_id: i32,
    // this uniquely identifiers the command that runs after pressing a binding (which is
    // retrieved by `master-key.do`); there can be multiple `command_id` values per
    // `key_id`, because `key_id` does not account for all `when` clause contexts
    pub(crate) command_id: i32,
    // these fields help us track and order binding outputs, we don't need them serialized
    #[serde(skip)]
    pub(crate) priority: f64,
    // bindings defined implicitly via `mode` are flagged here
    pub(crate) implicit: bool,
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) kind: String,
    pub(crate) prefix: String,
    pub(crate) mode: String,
    // a hash used to identify the file used to define the current binding set
    pub(crate) binding_hash: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct PrefixArgs {
    // this uniquely identifies the key sequence / mode / when clause for this binding
    pub(crate) key_id: i32,
    // this uniquely identified the key sequence / mode for this binding
    pub(crate) prefix_id: i32,
    // this identifies the prefix that should be present prior to this key press
    // (which is also encoded in the when clause for this binding)
    pub(crate) old_prefix_id: i32,
    // this uniquely identifiers the command that runs after pressing a binding
    // it is stored here to enable use of `binding_section`
    pub(crate) command_id: i32,
    // human readable field displaying the key sequence pressed to reach prefix command
    pub(crate) key: String,
    #[serde(skip)]
    pub(crate) priority: f64,
    pub(crate) mode: String,
    // a hash used to identify the file used to define the current binding set
    pub(crate) binding_hash: String,
    // NOTE: there are other arguments to `master-key.prefix` but they are not used by
    // automatically generated bindings, which is what this type is for
}

// BindingId uniquely is used to distinguish different bindings
// if these three fields are the same, there are conflicts in the keybinding file
#[derive(Clone, Debug, PartialEq, Hash)]
struct BindingId {
    key: Vec<String>,
    mode: String,
    when: String,
}
impl Eq for BindingId {}

// For each unique `BindingId`, we need to know a few things about it
#[derive(Clone)]
struct BindingProperties {
    // the span where the binding was first defined; if we find a second
    // definition our error message can point to the first definition
    span: Option<Range<usize>>,
    // the code tells us how to create `when` clauses that are conditioned
    // on this keypress having already happened (as a prefix)
    code: i32,
    // indicates where and how the binding was defined most recently
    reason: InsertReason,
}

// The reason a key was inserted. The ordering of these reasons determines their priority.
// When attempting to insert a key binding a second time, it only results in the creation
// of a new binding output when the reason is higher priority.
#[derive(PartialEq, PartialOrd, Clone)]
pub(crate) enum InsertReason {
    // a prefix defined via `prefixes` keyword in in `[[bind]]` (in `prefixes.anyOf = ["a",
    // "c"]` "a" and "c" are explicit prefixes)
    ExplicitPrefix,
    // a prefix defined via a `key` (in `key = "a b c"`, both "a" and "a b" are implicit
    // prefixes)
    ImplicitPrefix,
    // the last key in value of `key` (in `key = "a b c"`, `"c"` is the terminal key)
    TerminalKey,
    // a terminal key inserted in a source binding defined in `[[head]]`: unlike bindings in
    // the current file, a source file's bindings can be overwritten
    SourceTerminalKey,
}

// tracks all unique bindings
pub(crate) struct BindingCodes {
    prefixes: HashMap<BindingId, i32>,
    prefix_count: i32,
    codes: HashMap<BindingId, BindingProperties>,
    // `count` is used to generate new, unique `id` fields
    count: i32,
}

impl BindingCodes {
    pub(crate) fn new() -> Self {
        return BindingCodes {
            prefixes: HashMap::new(),
            prefix_count: 0,
            codes: HashMap::new(),
            count: 0,
        };
    }

    // the prefix code is used to differentiate unique sequences of keys for each mode
    pub(crate) fn prefix_code(&mut self, key: &Vec<impl ToString>, mode: &str) -> i32 {
        let key = BindingId {
            key: key.iter().map(ToString::to_string).collect(),
            mode: mode.to_string(),
            when: "".to_string(),
        };
        if !self.prefixes.contains_key(&key) {
            self.prefix_count += 1;
            self.prefixes.insert(key.clone(), self.prefix_count);
        }
        return self.prefixes[&key];
    }

    // the key code is used to differentiate unique pairings of key
    // press, mode and when clause
    pub(crate) fn key_code(
        &mut self,
        key: &Vec<impl ToString>,
        mode: &str,
        when: &Option<impl ToString>,
        span: &Option<Range<usize>>,
        warnings: &mut Vec<ParseError>,
        reason: InsertReason,
    ) -> ResultVec<(i32, bool)> {
        // Return value:
        // - i32: the code for the given key-mode-when tuple
        // - bool: whether we need to actually generate the binding output or if its already
        //   been accounted for in another output. This depends on the value of `reason`.
        let id = BindingId {
            key: key.iter().map(ToString::to_string).collect(),
            mode: mode.to_string(),
            when: match when {
                Some(x) => x.to_string(),
                Option::None => "".to_string(),
            },
        };
        // do we tell the caller to generate a new output binding?
        let output_binding;
        // what code do we return?
        let code;
        // do we need to insert this code into self.codes?
        let insert_into_codes;
        match reason {
            // terminal keys from this file must be inserted or they must raise an error
            InsertReason::TerminalKey => {
                if self.codes.contains_key(&id) {
                    let old = self.codes[&id].clone();
                    if old.reason == InsertReason::TerminalKey {
                        let errors: Vec<Result<i32>> = vec![
                            Err(err!(
                                "Duplicate key sequence for mode `{mode}`. First instance is \
                                    defined at "
                            ))
                            .with_range(span)
                            .with_ref_range(&old.span),
                            Err(err!(
                                "Duplicate key sequence for mode `{mode}`. This sequence is \
                                    also defined later in the file at "
                            ))
                            .with_range(&old.span)
                            .with_ref_range(span),
                        ];
                        return Err(errors
                            .into_iter()
                            .map(Result::unwrap_err)
                            .collect::<Vec<_>>())?;
                    } else if old.reason == InsertReason::SourceTerminalKey {
                        let error: Result<()> =
                            Err(note!("Key binding is also defined in the source file."))
                                .with_range(span);
                        if let Err(e) = error {
                            warnings.push(e);
                        }
                        code = old.code;
                        output_binding = true;
                        insert_into_codes = true;
                    } else {
                        code = old.code;
                        output_binding = true;
                        insert_into_codes = true;
                    }
                } else {
                    self.count += 1;
                    insert_into_codes = true;
                    code = self.count;
                    output_binding = true;
                }
            }
            // terminal keys from a source file can be overwritten
            InsertReason::SourceTerminalKey => {
                if self.codes.contains_key(&id) {
                    output_binding = false;
                    insert_into_codes = false;
                    code = self.codes[&id].code;
                } else {
                    output_binding = true;
                    insert_into_codes = true;
                    self.count += 1;
                    code = self.count;
                }
            }
            // we never generate an output for an explicit prefix but we might need to
            // define a new code and insert it into self.codes
            InsertReason::ExplicitPrefix => {
                output_binding = false;
                if self.codes.contains_key(&id) {
                    code = self.codes[&id].code;
                    insert_into_codes = false;
                } else {
                    self.count += 1;
                    insert_into_codes = true;
                    code = self.count;
                }
            }
            // implicit prefixes generate output when the key doesn't exist or when
            // when the existing key is defined by an explicit prefix
            InsertReason::ImplicitPrefix => {
                if self.codes.contains_key(&id) {
                    let old = self.codes[&id].clone();
                    code = old.code;
                    if old.reason == InsertReason::ExplicitPrefix {
                        output_binding = true;
                        insert_into_codes = true;
                    } else {
                        output_binding = false;
                        insert_into_codes = false;
                    }
                } else {
                    self.count += 1;
                    output_binding = true;
                    insert_into_codes = true;
                    code = self.count;
                }
            }
        }

        // insert the new code if necessary
        if insert_into_codes {
            self.codes.insert(
                id,
                BindingProperties {
                    span: span.clone(),
                    code,
                    reason,
                },
            );
        }
        return Ok((code, output_binding));
    }
}

// represent a vector of when clauses as a single clause (using `&&`)
fn join_when_vec(when: &Vec<String>) -> Option<String> {
    if when.len() == 0 {
        return None;
    } else {
        return Some(format!("({})", when.join(") && (")));
    }
}

/// Creates all valid prefixes of a vector: e.g. `[a, b, c]`
/// yields `[[a], [a, b], [a, b, c]]`.
pub(crate) fn list_prefixes(seq: impl Iterator<Item = impl ToString>) -> Vec<Vec<String>> {
    let mut all_prefixes = Vec::new();
    let mut current_prefix = Vec::new();
    for key in seq {
        current_prefix.push(key);
        all_prefixes.push(current_prefix.iter().map(ToString::to_string).collect())
    }

    return all_prefixes;
}

impl Binding {
    /// Generates the `BindingOutput` items that will be stored in `keybindings.json`
    ///
    /// For each `Binding` item there are actually many implied `keybinding.json` entries.
    /// We have to define duplicates for each `mode`, and each `prefix` element.
    pub(crate) fn outputs(
        &self,
        command_id: i32,
        binding_hash: &[u8; 32],
        scope: &Scope,
        is_source: bool,
        span: Option<Range<usize>>,
        codes: &mut BindingCodes,
        warnings: &mut Vec<ParseError>,
    ) -> ResultVec<Vec<BindingOutput>> {
        if self.is_removal() {
            return Ok(vec![BindingOutput::Remove {
                command: self.commands[0].command.clone(),
                key: self.key.join(" "),
                when: self.when.clone(),
            }]);
        }

        let mut result = Vec::new();
        let binding_hash_str = hex::encode(binding_hash);

        // create a distinct binding for each mode...
        let mut modes = self.mode.clone();
        modes.sort();
        for mode in modes {
            let mut when_with_mode = match &self.when {
                Some(when) => vec![when.clone()],
                Option::None => vec![],
            };
            if mode != scope.default_mode {
                when_with_mode.push(format!("master-key.mode == '{mode}'"));
            } else {
                when_with_mode.push(format!("!master-key.mode || master-key.mode == '{mode}'"))
            }
            let prefixes = match &self.prefixes {
                Prefix::AnyOf(x) => x,
                x @ _ => panic!("Unexpected, unresolved prefix: {x:?}"),
            };
            // ...and a distinct binding for each `self.prefix`
            for prefix in prefixes {
                self.outputs_for_mode_and_prefix(
                    command_id,
                    &binding_hash_str,
                    is_source,
                    &span,
                    &mode,
                    &prefix,
                    &when_with_mode,
                    codes,
                    &mut result,
                    warnings,
                )?;
            }
        }

        return Ok(result);
    }

    /// there are a few things going on with prefixes in this next function, which are worth
    /// delineating between
    ///
    /// explicit prefixes: those prefixes specified in `[[bind]]`; they list one or more
    /// sequences of keys that can occur before the defined keybinding.
    ///
    /// listed prefixes: this is the complete set of prefixes a given key sequence has,
    /// including the explicit prefix that gets prepended to the binding (e.g. "a b c" has
    /// two prefixes: "a" and "a b")
    ///
    /// Example:
    ///
    /// ```toml
    /// [[bind]]
    /// key = "a b"
    /// prefixes = ["x y", "k h"]
    /// ```
    ///
    /// there are two terminal bindings: one for the "x y" and one for the "k h" explicit
    /// prefix. This leads to two iterations of the `for explicit_prefix` loop below, where
    /// we generate BindingOutput::Prefix items as follows:
    ///
    /// - iteration 1 (prefix `"x y"`): `[["x"], ["x", "y"], ["x", "y", "a"]]`
    /// - iteration 2 (prefix `"k h"`): `[["k"], ["k", "h"], ["k", "h", "a"]]`
    ///
    /// We need to define a binding in `keybindings.json` per listed prefix because those each
    /// require a call to `master-key.prefix` to allow documentation to update between each
    /// key-press of a multi-press binding. This also allows for user specified keys to
    /// cancel a keybinding sequence (the same way escape cancels keybindings in vim). It is
    /// also how we could eventually implement vim-like behavior where one binding (e.g. `c`
    /// to change a line) could actually be a prefix of another (e.g. `c c` to comment a
    /// line).
    ///

    fn outputs_for_mode_and_prefix(
        &self,
        command_id: i32,
        binding_hash_str: &str,
        is_source: bool,
        span: &Option<Range<usize>>,
        mode: &str,
        explicit_prefix: &str,
        when_with_mode: &Vec<String>,
        codes: &mut BindingCodes,
        result: &mut Vec<BindingOutput>,
        warnings: &mut Vec<ParseError>,
    ) -> ResultVec<()> {
        // split the current explicit prefix into individual keys and then prepend
        // it to the key sequence for this binding
        let explicit_seq: Vec<_> = WHITESPACE
            .split(&explicit_prefix)
            .filter(|x| !x.is_empty())
            .collect();
        let explicit_len = explicit_seq.len();
        let prefix_seq = explicit_seq
            .into_iter()
            .chain(self.key.iter().map(String::as_str));

        // generate a keybindings.json entry for each listed prefix of this Binding
        let prefixes = list_prefixes(prefix_seq);

        let mut old_prefix_code = 0; // 0 is never returned by `key_code` method
        let mut old_prefix_str = "".to_string();
        let mut prefix_index = 0;
        for prefix in prefixes[0..(prefixes.len() - 1)].iter() {
            let mut when;
            let reason = if prefix_index >= explicit_len {
                InsertReason::ImplicitPrefix
            } else {
                InsertReason::ExplicitPrefix
            };
            let (key_code, generate_output) =
                codes.key_code(&prefix, &mode, &self.when, span, warnings, reason)?;
            let prefix_code = codes.prefix_code(&prefix, &mode);

            when = when_with_mode.clone();
            if old_prefix_code == 0 {
                // we check for a falsey rather than a 0 value, so that the keybindings
                // without a prefix trigger when the extension isn't activated
                when.push(String::from("!master-key.prefixCode"));
            } else {
                when.push(format!("master-key.prefixCode == {old_prefix_code}"));
            }
            let new_prefix_str = prefix.clone().join(" ");
            // the component of a prefix sequence that is part of an explicit `prefix`
            // does not generate new `mater-key.prefix` bindings
            if generate_output {
                let key = prefix.last().unwrap().clone();
                result.push(BindingOutput::Prefix {
                    key: key.clone(),
                    when: join_when_vec(&when),
                    args: PrefixArgs {
                        command_id,
                        binding_hash: binding_hash_str.to_string(),
                        priority: 0.0,
                        key_id: key_code,
                        prefix_id: prefix_code,
                        old_prefix_id: old_prefix_code,
                        mode: mode.to_string(),
                        key: new_prefix_str.clone(),
                    },
                });
            }
            old_prefix_code = prefix_code;
            old_prefix_str = new_prefix_str;
            prefix_index += 1;
        }

        // generate keybindings.json entry for this Binding's actual
        // command
        let mut when = when_with_mode.clone();
        if old_prefix_code == 0 {
            // we check for a falsey rather than a 0 value, so that the keybindings
            // without a prefix trigger when the extension isn't activated
            when.push(String::from("!master-key.prefixCode"));
        } else {
            when.push(format!("master-key.prefixCode == {old_prefix_code}"));
        }

        // we can unwrap here because non-implicit bindings always
        // throw an error if they already exist
        let (code, _) = codes.key_code(
            &prefixes.last().unwrap(),
            &mode,
            &self.when,
            span,
            warnings,
            if is_source {
                InsertReason::SourceTerminalKey
            } else {
                InsertReason::TerminalKey
            },
        )?;
        let prefix_code = if !self.finalKey {
            codes.prefix_code(&self.key, &mode)
        } else {
            -1
        };

        let key = self.key.last().unwrap().clone();
        result.push(BindingOutput::Do {
            key: key.clone(),
            when: join_when_vec(&when),
            args: BindingOutputArgs {
                command_id,
                binding_hash: String::from(binding_hash_str),
                key_id: code,
                prefix_id: prefix_code,
                old_prefix_id: old_prefix_code,
                mode: mode.to_string(),
                priority: self.priority,
                prefix: old_prefix_str,
                name: self.doc.name.clone(),
                kind: match &self.doc.kind {
                    Some(x) => x.clone(),
                    Option::None => String::new(),
                },
                implicit: self.implicit,
                description: self.doc.description.clone(),
            },
        });
        return Ok(());
    }
}

//
// ================ `[[bind]]` resolved for execution ================
//

// A reified binding is created when running `master-key.do` it has everything but the
// arguments of the individual commands resolved. It is also the type of object a rhai
// expression has access to when reviewing the history of commands that have been run.

#[allow(non_snake_case)]
#[wasm_bindgen(getter_with_clone)]
#[derive(Clone, Debug, CustomType)]
pub struct ReifiedBinding {
    #[rhai_type(skip)]
    pub error: Option<Vec<String>>,
    #[rhai_type(skip)]
    pub finalKey: bool,
    #[rhai_type(skip)]
    pub key: String,
    // pre-resolved commands (arguments are still defined by expressions)
    raw_commands: Vec<Command>,
    // as commands are resolved, one by run, they get stored here
    pub commands: Vec<CommandOutput>,
    // the keybinding mode active when this binding was reified
    pub mode: String,
    pub repeat: i32,
    #[wasm_bindgen(skip)]
    pub tags: Vec<Dynamic>,
    pub doc: BindingDoc,
    // stores any textual edits between this command and the text
    // via `vscode.workspace.onDidChangeTextDocument` (see `replay.ts` and `do.ts`)
    pub edit_document_id: i32,
    #[rhai_type(skip)]
    pub edit_text: String,
}

// most of this code is only covered by KeyFileResult which is run during integration tests
#[cfg_attr(coverage_nightly, coverage(off))]
impl ReifiedBinding {
    pub fn rhai_clone(&self) -> Self {
        return ReifiedBinding {
            error: None,
            raw_commands: Vec::new(),
            finalKey: self.finalKey,
            key: String::new(),
            commands: self.commands.clone(),
            mode: self.mode.clone(),
            repeat: self.repeat.clone(),
            tags: self.tags.clone(),
            doc: self.doc.clone(),
            edit_document_id: -1,
            edit_text: String::new(),
        };
    }

    pub fn new(binding: &Binding, scope: &mut Scope) -> ReifiedBinding {
        let repeat = match binding.repeat(scope) {
            Ok(x) => x,
            Err(e) => {
                let mut result = ReifiedBinding::noop(scope);
                result.error = Some(e.errors.iter().map(|er| format!("{er}")).collect());
                return result;
            }
        };
        let mode = match scope.state.get("mode") {
            Some(m) => match m.clone().into_immutable_string() {
                Ok(m) => m.into_owned(),
                Err(_) => scope.default_mode.clone(),
            },
            Option::None => scope.default_mode.clone(),
        };

        // if binding.doc.name == "" {
        //     msg = format!("tags: {:?}", binding.tags);
        // }
        return ReifiedBinding {
            // error: Some(vec![msg]),
            error: None,
            doc: binding.doc.clone(),
            tags: binding
                .tags
                .iter()
                .map(|x| Dynamic::from(ImmutableString::from(x)))
                .collect(),
            key: binding.key.join(" "),
            finalKey: binding.finalKey,
            mode,
            repeat,
            commands: Vec::new(),
            raw_commands: binding.commands.iter().map(Command::clone).collect(),
            edit_text: String::new(),
            edit_document_id: -1,
        };
    }

    pub fn merge(&self, other: &ReifiedBinding) -> ReifiedBinding {
        return ReifiedBinding {
            error: {
                if let Some(self_error) = &self.error {
                    if let Some(other_error) = &other.error {
                        Some(
                            self_error
                                .iter()
                                .chain(other_error.iter())
                                .cloned()
                                .collect(),
                        )
                    } else {
                        Some(self_error.clone())
                    }
                } else {
                    other.error.clone()
                }
            },
            finalKey: other.finalKey,
            key: format!("{} {}", self.key, other.key),
            raw_commands: self
                .raw_commands
                .iter()
                .chain(other.raw_commands.iter())
                .cloned()
                .collect(),
            commands: self
                .commands
                .iter()
                .chain(other.commands.iter())
                .cloned()
                .collect(),
            mode: other.mode.clone(),
            repeat: other.repeat,
            tags: self.tags.iter().chain(other.tags.iter()).cloned().collect(),
            doc: other.doc.clone(),
            edit_document_id: other.edit_document_id,
            edit_text: self.edit_text.clone() + other.edit_text.as_str(),
        };
    }

    // transform a list of commands into a reified binding, used to run stored commands (see
    // `storeCommand.ts`)
    pub fn from_commands(commands: Vec<Command>, scope: &Scope) -> ReifiedBinding {
        let mode = match scope.state.get("mode") {
            Some(m) => match m.clone().into_immutable_string() {
                Ok(m) => m.into_owned(),
                Err(_) => scope.default_mode.clone(),
            },
            Option::None => scope.default_mode.clone(),
        };

        return ReifiedBinding {
            error: None,
            doc: BindingDoc::default(),
            tags: vec![],
            key: "".to_string(),
            finalKey: true,
            mode,
            repeat: 0,
            commands: Vec::new(),
            raw_commands: commands,
            edit_text: String::new(),
            edit_document_id: -1,
        };
    }

    // error: a binding that results in some kind of error
    pub fn with_error(scope: &mut Scope, msg: impl Into<String>) -> ReifiedBinding {
        let mut result = Self::noop(scope);
        result.error = Some(vec![msg.into()]);
        return result;
    }

    // no-op: a command that does nothing, and may contain some information about possible
    // errors that were raised
    pub fn noop(scope: &Scope) -> Self {
        let mode = match scope.state.get("mode") {
            Some(m) => match m.clone().into_immutable_string() {
                Ok(m) => m.into_owned(),
                Err(_) => scope.default_mode.clone(),
            },
            Option::None => scope.default_mode.clone(),
        };

        return ReifiedBinding {
            error: None,
            tags: Vec::new(),
            doc: BindingDoc::default(),
            key: "".to_string(),
            finalKey: true,
            mode,
            repeat: 0,
            raw_commands: Vec::new(),
            commands: Vec::new(),
            edit_text: String::new(),
            edit_document_id: -1,
        };
    }
}

// this code is only covered by KeyFileResult which is run during integration tests
#[cfg_attr(coverage_nightly, coverage(off))]
#[wasm_bindgen]
impl ReifiedBinding {
    pub fn n_commands(&self) -> usize {
        return self.raw_commands.len();
    }

    pub fn has_command(&self, name: &str) -> bool {
        return self.raw_commands.iter().any(|x| x.command == name);
    }

    pub fn resolve_command(&mut self, i: i32, result: &mut KeyFileResult) -> CommandOutput {
        if i < 0 {
            return CommandOutput::noop();
        } else if (i as usize) < self.raw_commands.len() {
            let i = i as usize;
            if self.commands.len() == 0 {
                self.commands = vec![CommandOutput::noop(); self.raw_commands.len()];
            }
            // let mut debug = CommandOutput::noop();
            // let mut errors = Vec::new();
            // errors.push(format!(
            //     "Raw command pre-resolve: {:#?}",
            //     self.raw_commands[i]
            // ));
            let reified = self.raw_commands[i].resolve(result);
            // errors.push(format!("Raw command post-resolve: {reified:#?}"));
            // debug.errors = Some(errors);
            // return debug;

            self.commands[i] = reified.clone();
            return reified;
        } else {
            return CommandOutput::noop();
        }
    }

    pub fn store_command(&mut self, i: usize, result: CommandOutput) {
        if i < self.commands.len() {
            self.commands[i] = result;
        }
    }
}

//
// ================ Tests ================
//

#[allow(non_snake_case)]
#[cfg(test)]
mod tests {
    use test_log::test;

    use rhai::Dynamic;
    use std::collections::HashMap;

    use crate::file::tests::unwrap_table;

    use super::*;
    #[test]
    fn complete_parsing() {
        let data = r#"
        command = "do"
        args = { a = "2", b = 3 }
        key = "a"
        when = "joe > 1"
        mode = "normal"
        priority = 1
        default = "{{bind.foo_bar}}"
        foreach.index = [1,2,3]
        prefixes.anyOf = "c"
        finalKey = true
        repeat = "{{2+c}}"
        tags = ["foo", "bar"]
        doc.name = "foo"
        doc.description = "foo bar bin"
        doc.hideInPalette = false
        doc.hideInDocs = false
        doc.combined.name = "Up/down"
        doc.combined.key = "A/B"
        doc.combined.description = "bla bla bla"
        doc.kind = "biz"
        "#;

        let result = toml::from_str::<BindingInput>(data).unwrap();
        let mut scope = Scope::new();

        assert_eq!(
            String::from(result.command.into_inner().unwrap()),
            "do".to_string()
        );

        let args = result.args.unwrap().into_inner();
        assert_eq!(
            unwrap_table(&args),
            HashMap::from([
                ("a".into(), Value::String("2".into())),
                ("b".into(), Value::Integer(3))
            ])
        );
        let key: String = result.key.into_inner().unwrap().into();
        assert_eq!(key, "a".to_string());
        let when: String = result.when.unwrap().into_inner().into();
        assert_eq!(when, "joe > 1".to_string());
        let mode: Vec<String> = resolve!(result, mode, &mut scope).unwrap();

        assert_eq!(mode, ["normal"]);
        let priority: f64 = result.priority.unwrap().into_inner().into();
        assert_eq!(priority, 1.0);
        assert_eq!(
            result.default.unwrap().into_inner().0,
            "foo_bar".to_string()
        );
        let foreach = result.foreach.unwrap();
        let values = foreach.get("index").unwrap();
        let numbers: Vec<Value> = values.iter().map(|it| it.clone().into_inner()).collect();
        assert_eq!(
            numbers,
            [Value::Integer(1), Value::Integer(2), Value::Integer(3)]
        );

        assert_eq!(when, "joe > 1".to_string());
        let prefixes: Prefix = resolve!(result, prefixes, &mut scope).unwrap();
        let prefix_strs = match prefixes {
            Prefix::AnyOf(x) => x,
            _ => panic!("unexpected"),
        };
        assert_eq!(prefix_strs, ["c"]);

        let finalKey: bool = resolve!(result, finalKey, &mut scope).unwrap();
        assert_eq!(finalKey, true);

        let tags: Vec<String> = resolve!(result, tags, &mut scope).unwrap();
        assert_eq!(tags, ["foo".to_string(), "bar".to_string()]);

        let doc = result.doc.unwrap();
        let name: String = resolve!(doc, name, &mut scope).unwrap();
        assert_eq!(name, "foo");

        let description: String = resolve!(doc, description, &mut scope).unwrap();
        assert_eq!(description, "foo bar bin");

        let hideInDocs: bool = resolve!(doc, hideInDocs, &mut scope).unwrap();
        assert_eq!(hideInDocs, false);

        let hideInPalette: bool = resolve!(doc, hideInPalette, &mut scope).unwrap();
        assert_eq!(hideInPalette, false);

        let combined: CombinedBindingDoc =
            CombinedBindingDoc::new(doc.combined.unwrap(), &mut scope).unwrap();
        assert_eq!(combined.name, "Up/down");
        assert_eq!(combined.key, "A/B");
        assert_eq!(combined.description, "bla bla bla");

        let kind: String = resolve!(doc, kind, &mut scope).unwrap();
        assert_eq!(kind, "biz");
    }

    #[test]
    fn default_parsing() {
        let data = r#"
        key = "l"
        command = "cursorMove"
        args.to = "left"
        "#;

        let result = toml::from_str::<BindingInput>(data).unwrap();
        let mut scope = Scope::new();
        assert_eq!(
            String::from(result.key.into_inner().unwrap()),
            "l".to_string()
        );
        assert_eq!(
            String::from(result.command.into_inner().unwrap()),
            "cursorMove"
        );
        assert_eq!(
            unwrap_table(&result.args.unwrap().into_inner()),
            HashMap::from([("to".into(), Value::String("left".into()))])
        );

        let when: Option<String> = resolve!(result, when, &mut scope).unwrap();
        assert_eq!(when, None);
    }

    #[test]
    fn reserved_id_field() {
        let data = r#"
        id = "biz"
        key = "a"
        command = "foo"
        "#;

        let input = toml::from_str::<BindingInput>(data).unwrap();
        let mut scope = Scope::new();
        let mut warnings = Vec::new();
        let err = Binding::new(input, &mut scope, &mut warnings).unwrap_err();
        let report = err.report(data.as_bytes());
        assert!(report[0].message.contains("`id` field"));
    }

    #[test]
    fn simple_command_merging() {
        let data = r#"
        [[bind]]
        doc.name = "default"
        command = "cursorMove"
        prefixes.anyOf = ["a"]

        [[bind]]
        key = "l"
        doc.name = "←"
        args.to = "left"
        prefixes.anyOf = ["b", "c"]
        "#;

        let result = toml::from_str::<HashMap<String, Vec<BindingInput>>>(data).unwrap();
        let mut scope = Scope::new();
        let default = result.get("bind").unwrap()[0].clone();
        let left = result.get("bind").unwrap()[1].clone();
        let left = default.merge(left);

        let key: String = resolve!(left, key, &mut scope).unwrap();
        assert_eq!(key, "l".to_string());
        assert_eq!(
            String::from(left.command.into_inner().unwrap()),
            "cursorMove"
        );

        assert_eq!(
            unwrap_table(&left.args.unwrap().into_inner()),
            HashMap::from([("to".into(), Value::String("left".into()))])
        );

        let prefixes: Prefix = resolve!(left, prefixes, &mut scope).unwrap();
        let prefix_strs = match prefixes {
            Prefix::AnyOf(x) => x,
            _ => panic!("unexpected"),
        };
        assert_eq!(prefix_strs, ["b".to_string(), "c".to_string()]);

        let doc = left.doc.unwrap();
        assert!(doc.combined.is_none());
    }

    #[test]
    fn merge_nested_arguments() {
        let data = r#"
            [[bind]]
            doc.name = "default"
            command = "cursorMove"
            args.foo = { a = 2, b = 3, c = { x = 1 } }

            [[bind]]
            key = "r"
            doc.name = "→"
            args.foo = { d = 12, c = { y = 2 } }

            [[bind]]
            key = "x"
            doc.name = "expected"
            args.foo = { a = 2, b = 3, c = { x = 1, y = 2 }, d = 12 }
        "#;

        let result = toml::from_str::<HashMap<String, Vec<BindingInput>>>(data).unwrap();
        let default = result.get("bind").unwrap()[0].clone();
        let left = result.get("bind").unwrap()[1].clone();
        let expected = result.get("bind").unwrap()[2].clone();
        let left = default.merge(left);

        assert_eq!(
            left.args.unwrap().into_inner(),
            expected.args.unwrap().into_inner()
        );
    }

    #[test]
    fn merge_nested_array_arguments() {
        let data = r#"
            [[bind]]
            name = "default"
            command = "runCommands"

            [[bind.args.commands]]
            command = "step1"
            args.b = "bar"

            [[bind.args.commands]]
            command = "step2"
            args.x = "biz"

            [[bind]]
            name = "run"
            key = "x"
            command = "runCommands"

            [[bind.args.commands]]
            command = "step1"
            args.a = "foo"

            [[bind.args.commands]]
            command = "step2"
            args.y = "fiz"

            [[bind]]
            name = "run_merged"
            key = "x"
            command = "runCommands"

            [[bind.args.commands]]
            command = "step1"
            args = {a = "foo", b = "bar"}

            [[bind.args.commands]]
            command = "step2"
            args = {x = "biz", y = "fiz"}
        "#;

        let result = toml::from_str::<HashMap<String, Vec<BindingInput>>>(data).unwrap();
        let default = result.get("bind").unwrap()[0].clone();
        let left = result.get("bind").unwrap()[1].clone();
        let expected = result.get("bind").unwrap()[2].clone();
        let left = default.merge(left);

        assert_eq!(left.args, expected.args);
    }

    #[test]
    fn expands_foreach() {
        let data = r#"
            foreach.a = [1, 2]
            foreach.b = ["x", "y"]
            doc.name = 'test {{a+1}}-{{b + "z"}}'
            command = "run-{{a}}"
            args.value = "with-{{b}}"
        "#;

        let result = toml::from_str::<BindingInput>(data).unwrap();
        let mut scope = Scope::new();
        scope.parse_asts(&result).unwrap();
        let items = result.expand_foreach(&mut scope).unwrap();

        let expected_command = vec!["run-1", "run-1", "run-2", "run-2"];
        let expected_value = vec!["with-x", "with-y", "with-x", "with-y"];
        let expected_name = vec!["test 2-xz", "test 2-yz", "test 3-xz", "test 3-yz"];

        for i in 0..4 {
            let item = items[i].clone();
            let command: String = resolve!(item, command, &mut scope).unwrap();
            assert_eq!(command, expected_command[i]);

            let name: String = resolve!(item.doc.unwrap(), name, &mut scope).unwrap();
            assert_eq!(name, expected_name[i]);
            let args: Option<toml::Value> = resolve!(item, args, &mut scope).unwrap();
            let mut expected_args = toml::Table::new();
            expected_args.insert(
                "value".to_string(),
                toml::Value::String(expected_value[i].into()),
            );
            assert_eq!(args.unwrap(), toml::Value::Table(expected_args));
        }
    }

    #[test]
    fn expand_foreach_keys() {
        let data = r#"
            foreach.key = ["{{keys(`[0-9]`)}}"]
            doc.name = "update {{key}}"
            command = "foo"
            args.value = "{{key}}"
        "#;

        let result = toml::from_str::<BindingInput>(data).unwrap();
        let mut scope = Scope::new();
        scope.parse_asts(&result).unwrap();
        let items = result.expand_foreach(&mut scope).unwrap();

        let expected_name: Vec<String> =
            (0..9).into_iter().map(|n| format!("update {n}")).collect();
        let expected_value: Vec<String> = (0..9).into_iter().map(|n| format!("{}", n)).collect();

        assert_eq!(items.len(), 10);
        for i in 0..9 {
            let name: String = resolve!(items[i].doc.clone().unwrap(), name, &mut scope).unwrap();
            assert_eq!(name, expected_name[i]);
            let value: Option<toml::Value> = resolve!(items[i].clone(), args, &mut scope).unwrap();
            let mut table = toml::Table::new();
            table.insert(
                "value".to_string(),
                toml::Value::String(expected_value[i].clone()),
            );
            assert_eq!(value.unwrap(), toml::Value::Table(table));
        }
    }

    #[test]
    fn expand_args() {
        let data = r#"
            key = "k"
            doc.name = "test"
            command = "foo"
            args.value = '{{joe + "_biz"}}'
            args.number = '{{2+1}}'
        "#;

        let input = toml::from_str::<BindingInput>(data).unwrap();
        let mut scope = Scope::new();
        scope.parse_asts(&input).unwrap();
        let mut warnings = Vec::new();
        let result = Binding::new(input, &mut scope, &mut warnings).unwrap();

        scope.state.set_or_push("joe", Dynamic::from("fiz"));
        let flat_args: toml::Value = result.commands(&mut scope).unwrap()[0].clone().args.into();

        let mut args_expected = toml::map::Map::new();
        args_expected.insert(
            "value".to_string(),
            toml::Value::String("fiz_biz".to_string()),
        );
        args_expected.insert("number".to_string(), toml::Value::Integer(3));
        assert_eq!(flat_args, toml::Value::Table(args_expected));
    }

    #[test]
    fn mode_validation() {
        let data = r#"
        key = "a"
        command = "foo"
        mode = "bar"
        "#;

        let input = toml::from_str::<BindingInput>(data).unwrap();
        let mut scope = Scope::new();
        let mut warnings = Vec::new();
        let err = Binding::new(input, &mut scope, &mut warnings).unwrap_err();
        let report = err.report(data.as_bytes());
        assert!(report[0].message.contains("Undefined mode"));
        assert_eq!(report[0].range.start.line, 3);
    }

    #[test]
    fn final_key_validation() {
        let data = r#"
        key = "a"
        command = "runCommands"
        finalKey = true
        args.commands = ["a", "master-key.prefix"]
        "#;

        let input = toml::from_str::<BindingInput>(data).unwrap();
        let mut scope = Scope::new();
        let mut warnings = Vec::new();
        let err = Binding::new(input, &mut scope, &mut warnings).unwrap_err();
        let report = format!("{err}");
        assert!(report.contains("`finalKey`"));
    }

    #[test]
    fn bare_bindings_require_editor_focus() {
        let data = r#"
        key = "a"
        command = "foobar"
        "#;

        let input = toml::from_str::<BindingInput>(data).unwrap();
        let mut scope = Scope::new();
        let mut warnings = Vec::new();
        let result = Binding::new(input, &mut scope, &mut warnings).unwrap();
        assert!(result.when.unwrap().contains("editorTextFocus"))
    }

    #[test]
    fn default_is_wrong_type() {
        let data = r#"
        key = "a"
        command = "foo"
        default = "{{1+2}}"
        "#;

        let err = toml::from_str::<BindingInput>(data).unwrap_err();
        assert!(err.to_string().contains("default must"));
    }

    #[test]
    fn test_reified_binding_merge() {
        let binding1 = ReifiedBinding {
            error: Some(vec!["error1".to_string()]),
            finalKey: false,
            key: "ctrl+k".to_string(),
            raw_commands: Vec::new(),
            commands: Vec::new(),
            mode: "normal".to_string(),
            repeat: 1,
            tags: vec![Dynamic::from("tag1".to_string())],
            doc: BindingDoc::default(),
            edit_document_id: 10,
            edit_text: "edit1".to_string(),
        };

        let binding2 = ReifiedBinding {
            error: Some(vec!["error2".to_string()]),
            finalKey: true,
            key: "ctrl+j".to_string(),
            raw_commands: Vec::new(),
            commands: Vec::new(),
            mode: "insert".to_string(),
            repeat: 2,
            tags: vec![Dynamic::from("tag2".to_string())],
            doc: BindingDoc {
                name: "merged_doc".to_string(),
                ..BindingDoc::default()
            },
            edit_document_id: 20,
            edit_text: "edit2".to_string(),
        };

        let merged = binding1.merge(&binding2);

        assert_eq!(
            merged.error,
            Some(vec!["error1".to_string(), "error2".to_string()])
        );
        assert_eq!(merged.finalKey, true);
        assert_eq!(merged.key, "ctrl+k ctrl+j");
        assert_eq!(merged.mode, "insert");
        assert_eq!(merged.repeat, 2);
        assert_eq!(merged.tags.len(), 2);
        assert_eq!(merged.tags[0].clone().into_string().unwrap(), "tag1");
        assert_eq!(merged.tags[1].clone().into_string().unwrap(), "tag2");
        assert_eq!(merged.doc.name, "merged_doc");
        assert_eq!(merged.edit_document_id, 20);
        assert_eq!(merged.edit_text, "edit1edit2");
    }

    // TODO: are there any edge cases / failure modes I want to look at in the tests
    // (most of the things seem likely to be covered by serde / toml parsing, and the
    // stuff I would want to check should be done at a higher level when I'm working
    // through default resolution across multiple commands rather than the within
    // command tests I'm working on here)
}

// TODO: define the "output" type for `Binding` that can actually be passed to javascript

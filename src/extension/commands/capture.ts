import * as vscode from 'vscode';
import z from 'zod';
import { validateInput, clean } from '../utils';
import { commandArgs, CommandResult, WrappedCommandResult } from '../state';
import { MODE } from './mode';
import { state, onSet, recordedCommand } from '../state';
import { ReifiedMode, WhenNoBindingHeader } from '../../rust/parsing/lib/parsing';

import { bindings } from '../keybindings/config';
import { maxHistory, showExpressionErrors, showExpressionMessages } from './do';

// the `typeSubscription` tracks a hook on vscode's `type` event, which triggers an event
// for every keypress, and prevent the user's input from inserting characters in a file
let typeSubscription: vscode.Disposable | undefined;
let onTypeFn: (text: string) => void = async function (_text: string) {
    return;
};
async function onType(event: { text: string }) {
    return await onTypeFn(event.text);
}

// the `key.captured` value stores the content of type events
export const CAPTURE = 'captured';

function clearTypeSubscription() {
    if (typeSubscription) {
        typeSubscription.dispose();
        typeSubscription = undefined;
    }
}

// for each key press run a sequence of commands associated with `mode`
// (ala `mode.whenNoBinding.run`)
export async function runCommandsForMode(mode: ReifiedMode) {
    if (mode.name !== 'capture') {
        clearTypeSubscription();
    }
    if (mode.whenNoBinding() === WhenNoBindingHeader.Run) {
        if (!typeSubscription) {
            try {
                typeSubscription = vscode.commands.registerCommand('type', onType);
            } catch {
                vscode.window.
                    showErrorMessage(
                        clean(`Master key failed to capture keyboard input. You
                        might have an extension that is already listening to type events
                        (e.g. vscodevim).`),
                    );
            }
        }
        onTypeFn = async (typed: string) => {
            state.set(CAPTURE, typed);
            const binding = mode.run_commands(bindings);
            if (!showExpressionErrors(binding)) {
                for (let i = 0; i < binding.n_commands(); i++) {
                    const resolved_command = binding.resolve_command(i, bindings);
                    showExpressionMessages(resolved_command);
                    showExpressionErrors(resolved_command);
                    if (resolved_command.command !== 'master-key.ignore') {
                        const result = await vscode.commands.
                            executeCommand<WrappedCommandResult | void>(
                                resolved_command.command,
                                resolved_command.args,
                            );
                        const resolvedArgs = commandArgs(result);
                        if (resolvedArgs === 'cancel') {
                            return 'cancel';
                        }
                        if (resolvedArgs) {
                            resolved_command.args = resolvedArgs;
                        }
                        binding.store_command(i, resolved_command);
                    }
                }
                bindings.store_binding(binding, maxHistory);
            }
        };
    }
}

// The currently active capture session, if any. Commands bound during capture mode (such
// as Backspace and Enter; see package.json) use this to interact with the active
// `captureKeys` call.
type CaptureSession = {
    backspace: () => void;
    accept: () => void;
};
let activeCapture: CaptureSession | undefined;

type CaptureOptions = {
    // number of keys to capture before accepting automatically
    acceptAfter?: number;
    // called whenever the captured text changes (typing or backspace)
    onChange?: (captured: string) => void;
    // end capture (resolving with empty input) if backspace is pressed with nothing
    // captured
    cancelOnEmptyBackspace?: boolean;
};

// captureKeys requests input from the user by subscribing to `type` events and manages
// the captured string. It resolves once the user accepts (e.g. via Enter, see
// `master-key.captureAccept`), `acceptAfter` keys have been typed, or the user switches
// modes (e.g. via Escape).
export async function captureKeys(options: CaptureOptions = {}): Promise<string> {
    const oldMode = state.get<string>(MODE)!;
    if (!typeSubscription) {
        try {
            typeSubscription = vscode.commands.registerCommand('type', onType);
            state.set(MODE, 'capture');
            state.resolve();
        } catch {
            vscode.window.
                showErrorMessage(
                    clean(`Master key failed to capture keyboard input. You
                    might have an extension that is already listening to type events
                    (e.g. vscodevim).`),
                );
        }
    }

    // setup a promise that we'll fulfill within the `onType` function
    let stringResult = '';
    let isCaptured = false;
    let captureValue: (str: string) => void;
    const returnValue = new Promise<string>((res, _rej) => {
        captureValue = res;
    });

    const session: CaptureSession = {
        backspace() {
            if (isCaptured) {
                return;
            }
            if (stringResult.length === 0 && options.cancelOnEmptyBackspace) {
                finish();
                return;
            }
            stringResult = Array.from(stringResult).slice(0, -1).join('');
            options.onChange?.(stringResult);
        },
        accept() {
            finish();
        },
    };

    const finish = () => {
        if (isCaptured) {
            return;
        }
        isCaptured = true;
        clearTypeSubscription();
        if (activeCapture === session) {
            activeCapture = undefined;
        }
        state.set(MODE, oldMode);
        state.resolve();
        captureValue(stringResult);
    };

    activeCapture = session;

    // if a keybinding is defined that changes the key mode, we want to stop capturing keys
    // at this point
    onSet(MODE, (mode) => {
        if (mode !== 'capture') {
            clearTypeSubscription();
            if (activeCapture === session) {
                activeCapture = undefined;
            }
            if (!isCaptured) {
                isCaptured = true;
                // Switching modes cancels the active command, even if some keys have
                // already been captured.
                captureValue('');
            }
            return false;
        }
        return !isCaptured;
    });

    // actually handle key presses
    onTypeFn = async (str: string) => {
        if (isCaptured) {
            return;
        }
        stringResult += str;
        options.onChange?.(stringResult);
        if (
            options.acceptAfter !== undefined &&
            stringResult.length >= options.acceptAfter
        ) {
            finish();
        }
    };

    // Ensure that any key presses that occur after key capture is set are
    // in the right keybinding mode.
    await state.contextsUpdated();
    const captured = await returnValue;
    // Ensure any key presses that occur after capture is exited are
    // in the right keybinding mode
    await state.contextsUpdated();

    return captured;
}

const captureKeysArgs = z.object({
    text: z.string().optional(),
    acceptAfter: z.number().min(1),
});

/**
 * @command captureKeys
 * @section Inputting Strings
 * @order 110
 *
 * Awaits user input for a fixed number of key presses, and then stores the resulting
 * characters as a string in the variable `key.captured`, accessible in any subsequent
 * [expression](/expressions/index).
 *
 * While waiting for keys, the command activates the implicit
 * [`capture` mode](/bindings/mode#capture-mode). Typed characters are appended to the
 * captured text. The following keys are bound by default during capture mode:
 *
 * - **Backspace** runs [`master-key.captureBackspace`](/commands/captureBackspace),
 *   deleting the last captured character.
 * - **Enter** runs [`master-key.captureAccept`](/commands/captureAccept), accepting the
 *   text captured so far. If no keys have been captured, the command cancels.
 *
 * Input is also accepted automatically once `acceptAfter` keys have been captured. A
 * binding that changes modes (for example, Escape →
 * [`master-key.enterNormal`](/commands/enterNormal)) cancels the command, even if some
 * keys have already been captured. Because Backspace and Enter are ordinary capture-mode
 * bindings contributed in this extension's `package.json`, you can override them by
 * defining your own bindings for the `capture` mode.
 *
 * **Arguments**
 * - `acceptAfter`: The number of keys to capture
 *
 * > [!NOTE] Implementation detail
 * > The command also accepts a second, optional argument called `text`, which can
 * > directly express what keys to store in `captured` instead of requesting input from the
 * > user. This is not really useful when writing a `[[bind]]` entry, but is defined to make
 * > it easy to replay previously executed versions of this command (e.g. in a keyboard
 * > macro).
 */

async function captureKeysCmd(args_: unknown): Promise<CommandResult> {
    let args = validateInput('master-key.captureKeys', args_, captureKeysArgs);
    if (args) {
        const a = args;
        let text: string;
        if (args.text) {
            text = args.text;
        } else {
            text = await captureKeys({ acceptAfter: a.acceptAfter });
        }
        if (!text) {
            return 'cancel';
        }
        state.set(CAPTURE, text);
        args = { ...args, text };
    }
    return args;
}

function captureOneKey() {
    return captureKeys({ acceptAfter: 1, cancelOnEmptyBackspace: true });
}

const charArgs = z.
    object({
        char: z.string().optional(),
        replaceWholeSelection: z.boolean().optional(),
    }).
    strict();

/**
 * @command replaceChar
 * @order 110
 *
 * Replace character under the cursor with the given character: if `char` is left blank,
 * user is prompted for the character. When `replaceWholeSelection` is true, the entire
 * selected range is replaced with the given character repeated to match the length of
 * the selection.
 *
 * While the user is prompted for a character (during the implicit
 * [`capture` mode](/bindings/mode#capture-mode)),
 * pressing either Backspace or Enter cancels the command.
 *
 * **Arguments**
 * - `char` (optional): character to replace with
 * - `replaceWholeSelection` (optional): when true, replace the entire selected range with
 *   the given character repeated to match the length of the selection.
 */
async function replaceChar(args_: unknown): Promise<CommandResult> {
    const editor_ = vscode.window.activeTextEditor;
    if (!editor_) {
        return;
    }
    const editor = editor_!;

    let args = validateInput('replaceChar', args_, charArgs);
    if (args) {
        let char = args.char;
        if (char === undefined) {
            char = await captureOneKey();
            if (!char) {
                return 'cancel';
            }
        }
        const replaceWholeSelection = args.replaceWholeSelection === true;
        editor.edit((edit) => {
            for (const s of editor.selections) {
                if (replaceWholeSelection && !s.isEmpty) {
                    const range = new vscode.Range(s.start, s.end);
                    const length = editor.document.getText(range).length;
                    edit.replace(range, char.repeat(length));
                } else {
                    edit.replace(
                        new vscode.Range(s.active, s.active.translate(0, 1)),
                        char,
                    );
                }
            }
        });
        args = { ...args, char };
    }
    return args;
}

/**
 * @command insertChar
 * @order 110
 *
 * Insert given character at the cursor location: if `char` is left blank,
 * user is prompted for the character.
 *
 * While the user is prompted for a character (during the implicit
 * [`capture` mode](/bindings/mode#capture-mode)),
 * pressing either Backspace or Enter cancels the command.
 *
 * **Arguments**
 * - `char` (optional): character to insert with
 */
async function insertChar(args_: unknown): Promise<CommandResult> {
    const editor_ = vscode.window.activeTextEditor;
    if (!editor_) {
        return;
    }
    const editor = editor_!;

    let args = validateInput('insertChar', args_, charArgs);
    if (args) {
        let char = args.char;
        if (char === undefined) {
            char = await captureOneKey();
            if (!char) {
                return 'cancel';
            }
        }
        editor.edit((edit) => {
            for (const s of editor.selections) {
                edit.insert(s.active, char);
            }
        });
        args = { ...args, char };
    }
    return args;
}

/**
 * @command captureBackspace
 * @section Inputting Strings
 * @order 110
 *
 * Removes the last character from the text currently being captured by an input-capture
 * command (such as [`master-key.captureKeys`](/commands/captureKeys) or
 * [`master-key.search`](/commands/search) with `acceptAfter`). During a one-character
 * prompt (such as [`master-key.replaceChar`](/commands/replaceChar) or
 * [`master-key.insertChar`](/commands/insertChar)), where nothing has been captured yet,
 * this cancels the command. Has no effect when no capture session is active.
 *
 * This command is bound to Backspace by default during the implicit
 * [`capture` mode](/bindings/mode#capture-mode), via a binding contributed in
 * `package.json`. Defining your own binding for Backspace in the `capture` mode overrides
 * that default, and you can also bind any other key to this command.
 */
function captureBackspace() {
    activeCapture?.backspace();
}

/**
 * @command captureAccept
 * @section Inputting Strings
 * @order 110
 *
 * Updates the captured text with the current input and ends the active input-capture
 * command (such as [`master-key.captureKeys`](/commands/captureKeys) or
 * [`master-key.search`](/commands/search) with `acceptAfter`). If no text has been
 * captured, the calling command is canceled. Has no effect when no capture session is
 * active.
 *
 * This command is bound to Enter by default during the implicit
 * [`capture` mode](/bindings/mode#capture-mode), via a binding contributed in
 * `package.json`. Defining your own binding for Enter in the `capture` mode overrides that
 * default, and you can also bind any other key to this command.
 */
function captureAccept() {
    activeCapture?.accept();
}

////////////////////////////////////////////////////////////////////////////////////////////
// activation

export function defineState() {
    state.define(CAPTURE, '');
}

export async function activate(_context: vscode.ExtensionContext) {
    return;
}

export async function defineCommands(context: vscode.ExtensionContext) {
    context.subscriptions.push(
        vscode.commands.registerCommand(
            'master-key.captureKeys',
            recordedCommand(captureKeysCmd),
        ),
    );

    context.subscriptions.push(
        vscode.commands.registerCommand(
            'master-key.captureBackspace',
            captureBackspace,
        ),
    );

    context.subscriptions.push(
        vscode.commands.registerCommand(
            'master-key.captureAccept',
            captureAccept,
        ),
    );

    context.subscriptions.push(
        vscode.commands.registerCommand(
            'master-key.replaceChar',
            recordedCommand(replaceChar),
        ),
    );

    context.subscriptions.push(
        vscode.commands.registerCommand(
            'master-key.insertChar',
            recordedCommand(insertChar),
        ),
    );
}

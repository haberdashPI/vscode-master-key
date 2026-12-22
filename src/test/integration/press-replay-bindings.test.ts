import { test, expect } from './config';
import { activateKeybindings, openFile } from './utils';
import { Page } from '@playwright/test';

async function macroIsRecording(workbox: Page) {
    const statusBarMode = workbox.locator(
        'div[aria-label="Keybinding Mode: rec: normal"]',
    );
    await expect(statusBarMode).toHaveClass(/error-kind/);
}

async function macroIsNotRecording(workbox: Page) {
    const statusBarMode = workbox.locator(
        'div[aria-label="Keybinding Mode: normal"]',
    );
    await expect(statusBarMode).toBeAttached();
}

test.describe('Recorded keypresses', () => {
    async function setup(workbox: Page) {
        await activateKeybindings(workbox, 'replayMotions.toml');
        await openFile(workbox, 'macro.md');
        const editor = workbox.getByLabel('macro.md').
            filter({ has: workbox.getByText('a b c ') }).
            filter({ has: workbox.getByRole('code') });
        const pos = await workbox.getByRole('button').
            filter({ hasText: /Ln [0-9]+, Col [0-9]+/ });
        // TODO: debug even though the editor reports that we're in normal mode
        // the keys aren't responding as such without pressing 'Escape' above
        // (oddly this doesn't happen when I debug the program)
        await editor.press('Escape');
        return { editor, pos };
    };

    test('Handles basic recording', async ({ workbox }) => {
        const { editor, pos } = await setup(workbox);
        await editor.press('Shift+q');
        macroIsRecording(workbox);

        await editor.press('l');
        await editor.press('j');
        await expect(pos).toHaveText('Ln 2, Col 2');

        await editor.press('Shift+q');
        macroIsNotRecording(workbox);

        await editor.press('q');
        await editor.press('q');
        await expect(pos).toHaveText('Ln 3, Col 3');
    });

    test('Replays history directly', async ({ workbox }) => {
        const { editor, pos } = await setup(workbox);

        await editor.press('l');
        await editor.press('j');
        await expect(pos).toHaveText('Ln 2, Col 2');
        await editor.press('q');
        await editor.press('l');
        await expect(pos).toHaveText('Ln 3, Col 2');
    });

    test('Replays `finalKey = false` sequence as single command', async ({ workbox }) => {
        const { editor, pos } = await setup(workbox);

        await editor.press('z');
        await editor.press('x');
        await expect(pos).toHaveText('Ln 2, Col 2');
        await editor.press('q');
        await editor.press('l');
        await expect(pos).toHaveText('Ln 3, Col 3');
    });

    if (process.env.CI !== 'true') {
        test('Replays counts', async ({ workbox }) => {
            const { editor, pos } = await setup(workbox);

            await editor.press('Shift+q');
            macroIsRecording(workbox);

            await editor.press('Shift+3');
            await editor.press('l');
            await expect(pos).toHaveText('Ln 1, Col 4');
            await editor.press('Shift+q');
            macroIsNotRecording(workbox);

            await editor.press('q');
            await editor.press('q');
            await expect(pos).toHaveText('Ln 1, Col 7');
        });
    }

    if (process.env.CI !== 'true') {
        test('Replays search', async ({ workbox }) => {
            const { editor, pos } = await setup(workbox);
            await editor.press('Shift+q');
            macroIsRecording(workbox);

            await editor.press('/');
            const search = workbox.getByRole('textbox', { name: 'Search' });
            await search.pressSequentially('c d');
            await search.press('Enter');
            await expect(pos).toHaveText('Ln 1, Col 4');
            await editor.press('Shift+q');
            macroIsNotRecording(workbox);

            await editor.press('Shift+3');
            await editor.press('h');
            await editor.press('q');
            await editor.press('q');
            await expect(pos).toHaveText('Ln 1, Col 4');
        });
    }

    if (process.env.CI !== 'true') {
        test('Replays search with `acceptAfter`', async ({ workbox }) => {
            const { editor, pos } = await setup(workbox);
            await editor.press('Shift+q');
            macroIsRecording(workbox);

            await editor.press('t');
            await editor.press('c');
            await expect(pos).toHaveText('Ln 1, Col 4');
            await editor.press('Shift+q');
            macroIsNotRecording(workbox);

            await editor.press('Shift+3');
            await editor.press('h');
            await editor.press('q');
            await editor.press('q');
            await expect(pos).toHaveText('Ln 1, Col 4');
        });
    }

    if (process.env.CI !== 'true') {
        test(
            'Backspace and Enter edit captured input in captureKeys',
            async ({ workbox }) => {
                const { editor, pos } = await setup(workbox);
                await editor.press('s');
                await editor.press('x');
                await editor.press('Backspace');
                await editor.press('c');
                await editor.press('Enter');
                await expect(pos).toHaveText('Ln 1, Col 4');
                await expect(workbox.getByText('a b c d')).toBeVisible();
            },
        );

        test('Backspace and Enter edit captured input in search', async ({ workbox }) => {
            const { editor, pos } = await setup(workbox);
            await editor.press('y');
            await editor.press('x');
            await editor.press('Backspace');
            await editor.press('c');
            await editor.press('Enter');
            await expect(pos).toHaveText('Ln 1, Col 4');
            await expect(workbox.getByText('a b c d')).toBeVisible();
        });

        test(
            'Backspace and Enter cancel one-key capture',
            async ({ workbox }) => {
                const { editor } = await setup(workbox);
                await editor.press('r');
                await editor.press('Backspace');
                await expect(workbox.getByText('a b c d')).toBeVisible();

                await editor.press('r');
                await editor.press('Enter');
                await expect(workbox.getByText('a b c d')).toBeVisible();

                await editor.press('Control+i');
                await editor.press('Backspace');
                await expect(workbox.getByText('a b c d')).toBeVisible();

                await editor.press('Control+i');
                await editor.press('Enter');
                await expect(workbox.getByText('a b c d')).toBeVisible();

                await editor.press('r');
                await editor.press('x');
                await expect(workbox.getByText('x b c d')).toBeVisible();
            },
        );

        test(
            'Mode-switching binding cancels capture after partial input',
            async ({ workbox }) => {
                const { editor, pos } = await setup(workbox);
                await editor.press('s');
                await editor.press('c');
                await editor.press('Escape');
                await expect(pos).toHaveText('Ln 1, Col 1');

                await editor.press('y');
                await editor.press('c');
                await expect(pos).toHaveText('Ln 1, Col 4');
                await editor.press('Escape');
                await expect(pos).toHaveText('Ln 1, Col 1');
            },
        );
    }
    if (process.env.CI !== 'true') {
        test('Replays search with canceled input', async ({ workbox }) => {
            const { editor, pos } = await setup(workbox);
            await editor.press('Shift+q');
            macroIsRecording(workbox);

            await editor.press('t');
            await editor.press('Escape');
            await editor.press('t');
            await editor.press('c');
            await expect(pos).toHaveText('Ln 1, Col 4');
            await editor.press('Shift+q');
            macroIsNotRecording(workbox);

            await editor.press('Shift+3');
            await editor.press('h');
            await editor.press('q');
            await editor.press('q');
            await expect(pos).toHaveText('Ln 1, Col 4');
        });
    }

    if (process.env.CI !== 'true') {
        test('Replays captures keys', async ({ workbox }) => {
            const { editor, pos } = await setup(workbox);
            await editor.press('Shift+q');
            macroIsRecording(workbox);

            await editor.press('s');
            await editor.press('c');
            await editor.press(' ');
            await expect(pos).toHaveText('Ln 1, Col 4');
            await editor.press('Shift+q');
            macroIsNotRecording(workbox);

            await editor.press('Shift+3');
            await editor.press('h');
            await editor.press('q');
            await editor.press('q');
            await expect(pos).toHaveText('Ln 1, Col 4');
        });
    }

    if (process.env.CI !== 'true') {
        test('Replays captures keys with cancel', async ({ workbox }) => {
            const { editor, pos } = await setup(workbox);
            await editor.press('Shift+q');
            macroIsRecording(workbox);

            await editor.press('s');
            await editor.press('Escape');
            await editor.press('s');
            await editor.press('c');
            await editor.press(' ');
            await expect(pos).toHaveText('Ln 1, Col 4');
            await editor.press('Shift+q');
            macroIsNotRecording(workbox);

            await editor.press('Shift+3');
            await editor.press('h');
            await editor.press('q');
            await editor.press('q');
            await expect(pos).toHaveText('Ln 1, Col 4');
        });
    }

    if (process.env.CI !== 'true') {
        test('Repeats replay using count', async ({ workbox }) => {
            const { editor, pos } = await setup(workbox);
            await editor.press('Shift+q');
            macroIsRecording(workbox);

            await editor.press('l');
            await expect(pos).toHaveText('Ln 1, Col 2');
            await editor.press('Shift+q');
            macroIsNotRecording(workbox);

            await editor.press('Shift+2');
            await editor.press('q');
            await editor.press('c');
            await expect(pos).toHaveText('Ln 1, Col 5');
        });
    }

    test('Replay stored commands', async ({ workbox }) => {
        const result = await setup(workbox);
        const pos = result.pos;
        let editor = result.editor;

        await editor.press('Shift+q');
        macroIsRecording(workbox);

        await editor.press('d');
        await editor.press('w');
        editor = workbox.getByLabel('macro.md').
            filter({ has: workbox.getByText('b c ') }).
            filter({ has: workbox.getByRole('code') });
        await expect(pos).toHaveText('Ln 1, Col 1');
        await editor.press('Shift+q');
        macroIsNotRecording(workbox);

        await editor.press('q');
        await editor.press('q');
        await expect(pos).toHaveText('Ln 1, Col 1');
        editor = workbox.getByLabel('macro.md').
            filter({ has: workbox.getByText('c d') }).
            filter({ has: workbox.getByRole('code') });
        expect(editor).toBeVisible();
    });

    test('Can replay insert text', async ({ workbox }) => {
        const result = await setup(workbox);
        const pos = result.pos;
        let editor = result.editor;

        await editor.press('Shift+q');
        macroIsRecording(workbox);

        await editor.press('i');
        await editor.press('x');
        editor = workbox.locator('[id="workbench.parts.editor"]').
            getByRole('textbox', { name: 'The editor is not accessible' });
        await editor.press('Escape');
        await editor.press('Shift+q');
        macroIsNotRecording(workbox);

        await editor.press('q');
        await editor.press('q');
        await expect(pos).toHaveText('Ln 1, Col 3');
        expect(editor).toBeVisible();
    });

    test('Can nest replay', async ({ workbox }) => {
        const { editor, pos } = await setup(workbox);
        await editor.press('Shift+q');
        macroIsRecording(workbox);

        await editor.press('l');
        await editor.press('q');
        await editor.press('l');
        await expect(pos).toHaveText('Ln 1, Col 3');
        await editor.press('Shift+q');
        macroIsNotRecording(workbox);

        await editor.press('q');
        await editor.press('q');
        await expect(pos).toHaveText('Ln 1, Col 5');
    });

    // TODO: test repeating two macros
});

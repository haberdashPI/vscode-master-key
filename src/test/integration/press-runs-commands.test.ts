import { test, expect } from './config';
import { activateKeybindings, openFile } from './utils';
import { Page } from '@playwright/test';

test.describe('mode.whenNoBindings.run option', () => {
    async function setup(workbox: Page) {
        await activateKeybindings(workbox, 'replaceCharsMode.toml');
        await openFile(workbox, 'text.md');
        const editor = workbox.getByLabel('text.md').
            filter({ has: workbox.getByText('fugiat magna ') }).
            filter({ has: workbox.getByRole('code') });
        const pos = await workbox.getByRole('button').
            filter({ hasText: /Ln [0-9]+, Col [0-9]+/ });
        return { editor, pos };
    };

    test('replaces chars', async ({ workbox }) => {
        const result = await setup(workbox);
        const pos = result.pos;
        let editor = result.editor;

        await editor.pressSequentially('This is a test of replace ');
        let newText = workbox.getByText('This is a test of replace ');
        await expect(newText).toBeVisible();
        await expect(pos).toHaveText('Ln 1, Col 27');
        editor = workbox.locator('[id="workbench.parts.editor"]').
            getByRole('textbox', { name: 'The editor is not accessible' });
        await editor.press('Alt+Shift+r');
        // wait for mode to change
        const statusBarMode = workbox.locator(
            'div[aria-label="Keybinding Mode: replace"]',
        );
        await expect(statusBarMode).toBeVisible();
        await editor.pressSequentially('mode ', { delay: 100 });
        newText = workbox.getByText('replace mode do');
        await expect(newText).toBeVisible();
    });

    test(
        'replaces entire selection when replaceWholeSelection is true ' +
        'and falls back to single char on empty selection',
        async ({ workbox }) => {
            const result = await setup(workbox);
            const editor = result.editor;

            await editor.pressSequentially('This is a test of replace ');
            await expect(
                workbox.getByText('This is a test of replace '),
            ).toBeVisible();

            const textbox = workbox.locator('[id="workbench.parts.editor"]').
                getByRole('textbox', { name: 'The editor is not accessible' });
            for (let i = 0; i < 7; i++) {
                await textbox.press('Shift+ArrowRight');
            }
            await textbox.press('Alt+Shift+s');
            const statusBarMode = workbox.locator(
                'div[aria-label="Keybinding Mode: replaceWholeSelection"]',
            );
            await expect(statusBarMode).toBeVisible();
            await textbox.pressSequentially('X', { delay: 100 });

            await expect(
                workbox.getByText(
                    'This is a test of replace XXXXXXX fugiat magna',
                ),
            ).toBeVisible();

            await textbox.press('Home');
            await textbox.pressSequentially('X', { delay: 100 });

            await expect(
                workbox.getByText(
                    'Xhis is a test of replace XXXXXXX fugiat magna',
                ),
            ).toBeVisible();
        },
    );

    if (process.env.CI !== 'true') {
        test('can be recorded and replayed', async ({ workbox }) => {
            const result = await setup(workbox);
            const pos = result.pos;
            let editor = result.editor;

            await editor.pressSequentially('This is a test of replace ');
            let newText = workbox.getByText('This is a test of replace ');
            await expect(newText).toBeVisible();
            await expect(pos).toHaveText('Ln 1, Col 27');
            editor = workbox.locator('[id="workbench.parts.editor"]').
                getByRole('textbox', { name: 'The editor is not accessible' });
            await editor.press('Control+Shift+q');
            await editor.press('Alt+Shift+r');
            // wait for mode to change
            const statusBarMode = workbox.locator(
                'div[aria-label="Keybinding Mode: rec: replace"]',
            );
            await expect(statusBarMode).toBeVisible();
            await editor.pressSequentially('mode ', { delay: 100 });
            newText = workbox.getByText('replace mode do');
            await expect(newText).toBeVisible();
            await editor.press('Alt+Shift+r');
            await editor.press('Control+Shift+q');
            await editor.press('Control+q');
            await expect(pos).toHaveText('Ln 1, Col 37');
        });
    }
});

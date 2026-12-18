import { expect } from './config';
import { Page } from '@playwright/test';

export async function openFile(page: Page, file: string) {
    await page.getByRole('main').press('ControlOrMeta+P');
    const openInput = page.getByRole(
        'textbox',
        { name: 'Search files by name (append' },
    );
    await openInput.pressSequentially(file);
    while (await openInput.isVisible()) {
        await openInput.press('Enter', { delay: 100 });
        await openInput.waitFor({ state: 'hidden', timeout: 1000 }).catch(() => {});
    }
    return;
}

export async function runCommand(page: Page, command: string) {
    await page.getByRole('main').press('ControlOrMeta+Shift+P');
    const palette = await page.getByPlaceholder('Type the name of a command to run.');
    await palette.pressSequentially(command);
    while (await palette.isVisible()) {
        await palette.press('Enter', { delay: 100 });
        await palette.waitFor({ state: 'hidden', timeout: 1000 }).catch(() => {});
    }
    return;
}

export async function activateKeybindings(page: Page, file: string) {
    // open binding file
    await openFile(page, file);

    await runCommand(
        page,
        'Master Key: Toggle automatic display of command ' +
        'suggestions in sidebar',
    );

    // load current file as a keybinding
    await runCommand(page, 'Master Key: Activate Keybindings');
    const selectMethod = page.getByRole(
        'textbox',
        { name: 'Type to narrow down results' },
    );
    await expect(selectMethod).toBeFocused();
    await selectMethod.pressSequentially('Current File');
    await selectMethod.press('Enter');

    await expect(page.getByText('// AUTOMATED BINDINGS START').first()).toBeVisible();
    // NOTE: for a time VSCode showed the the bindings in a pop-up modal editor that needed
    // to be closed before interacting with the other files
    //
    // BUT: in subsequent versions this modal was disabled. This code is left here to make
    // it more discoverable, in case this command or something like it becomes necessary
    // again
    //
    // await page.getByRole('button', { name: 'Close Modal Editor (Escape)' }).click();
    return;
}

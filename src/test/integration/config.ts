/**
 * Copyright (c) Microsoft Corporation.
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 * http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */
import { test as base, type Page, _electron } from '@playwright/test';
import { downloadAndUnzipVSCode } from '@vscode/test-electron/out/download';
export { expect } from '@playwright/test';
import path from 'path';
// import os from 'os';
import fs from 'fs';

export type TestOptions = {
    vscodeVersion: string;
};

type TestFixtures = TestOptions & {
    workbox: Page;
    createProject: () => Promise<string>;
    createTempDir: () => Promise<string>;
};

export const test = base.extend<TestFixtures>({
    vscodeVersion: ['insiders', { option: true }],
    workbox: async ({ vscodeVersion, createProject, createTempDir }, use) => {
        const defaultCachePath = await createTempDir();
        const vscodePath = await downloadAndUnzipVSCode(vscodeVersion);
        const coverage = process.env.COVERAGE === 'true';
        const ci = process.env.CI === 'true';
        if (coverage) {
            await fs.promises.mkdir(
                path.join(__dirname, '../../../coverage/integration/tmp/'),
                { recursive: true },
            );
        }
        let env = {};
        if (coverage) {
            env = { NODE_V8_COVERAGE: './coverage/integration/tmp/' };
        }
        // `DISPLAY` and `XAUTHORITY` are set when running under `xvfb-run` (e.g. in the
        // sandbox VM, see `sandbox/run-in-vm.sh`); CI starts its own Xvfb on :99
        const display = process.env.DISPLAY || (ci ? ':99' : undefined);
        if (display) {
            env = { ...env, DISPLAY: display };
        }
        if (process.env.XAUTHORITY) {
            env = { ...env, XAUTHORITY: process.env.XAUTHORITY };
        }

        const electronApp = await _electron.launch({
            executablePath: vscodePath,
            env,
            args: [
                ...(coverage ? ['--experimental-test-coverage'] : []),
                // eslint-disable-next-line @stylistic/max-len
                // Stolen from https://github.com/microsoft/vscode-test/blob/0ec222ef170e102244569064a12898fb203e5bb7/lib/runTest.ts#L126-L160
                // https://github.com/microsoft/vscode/issues/84238
                '--no-sandbox',
                // https://github.com/microsoft/vscode-test/issues/221
                '--disable-gpu-sandbox',
                // https://github.com/microsoft/vscode-test/issues/120
                '--disable-updates',
                '--skip-welcome',
                '--skip-release-notes',
                '--disable-workspace-trust',
                `--extensionDevelopmentPath=${path.join(__dirname, '..', '..', '..')}`,
                `--extensions-dir=${path.join(defaultCachePath, 'extensions')}`,
                `--user-data-dir=${path.join(defaultCachePath, 'user-data')}`,
                await createProject(),
            ],
        });

        const workbox = await electronApp.firstWindow();
        await workbox.context().tracing.start({
            screenshots: true,
            snapshots: true,
            title: test.info().title,
        });
        await use(workbox);
        const tracePath = test.info().outputPath('trace.zip');
        await workbox.context().tracing.stop({ path: tracePath });
        test.info().attachments.push({
            name: 'trace',
            path: tracePath,
            contentType: 'application/zip',
        });

        await electronApp.close();
        const logPath = path.join(defaultCachePath, 'user-data');
        if (fs.existsSync(logPath)) {
            const logOutputPath = test.info().outputPath('vscode-logs');
            await fs.promises.cp(logPath, logOutputPath, { recursive: true });
        }
    },
    createProject: async ({ createTempDir }, use) => {
        await use(async () => {
            // We want to be outside of the project directory to avoid already installed
            // dependencies.
            const projectPath = await createTempDir();
            if (fs.existsSync(projectPath))
                await fs.promises.rm(projectPath, { recursive: true });
            console.log(`Creating project in ${projectPath}`);
            await fs.promises.mkdir(projectPath);
            const testProject = path.join(__dirname, 'test-workspace');
            await fs.promises.cp(
                testProject,
                projectPath,
                { recursive: true },
            );
            return projectPath;
        });
    },
    createTempDir: async ({ }, use) => {
        const tempDirs: string[] = [];
        await use(async () => {
            const tempDirPrefix = '/tmp/pwtest-';
            const tempDir = await fs.promises.realpath(
                await fs.promises.mkdtemp(tempDirPrefix),
            );
            tempDirs.push(tempDir);
            return tempDir;
        });
        for (const tempDir of tempDirs)
            await fs.promises.rm(tempDir, { recursive: true });
    },
});

(function () {
    const tauri = window.__TAURI__;
    const data = new Map();
    const writeQueues = new Map();

    if (!tauri || !tauri.core || typeof tauri.core.invoke !== 'function') {
        throw new Error('Aurum Accounts requires the Tauri runtime bridge.');
    }

    const invokeTauri = (command, args = {}) => tauri.core.invoke(command, args);
    const emitPlatformError = (error, operation) => {
        const detail = error instanceof Error ? error.message : String(error);
        console.error(`Platform operation failed (${operation}): ${detail}`, error);
        window.dispatchEvent(new CustomEvent('aurum-platform-error', {
            detail: { error, operation }
        }));
    };
    const unsupported = operation => {
        const error = new Error(`Unsupported platform operation: ${operation}.`);
        emitPlatformError(error, operation);
        return Promise.reject(error);
    };
    const listenTauri = (eventName, handler) => {
        if (!tauri.event || typeof tauri.event.listen !== 'function') {
            emitPlatformError(new Error('Tauri event API is unavailable.'), eventName);
            return () => {};
        }
        let active = true;
        const listener = tauri.event.listen(eventName, event => {
            if (active) handler(event.payload);
        });
        return () => {
            active = false;
            listener.then(unlisten => unlisten()).catch(error => {
                emitPlatformError(error, `unlisten ${eventName}`);
            });
        };
    };

    const platform = {
        runtime: 'tauri',
        isTauri: true,
        dataDirectory: '',
        buildInfo: null,

        ready: (async () => {
            const [documents, buildInfo, dataDirectory] = await Promise.all([
                invokeTauri('load_legacy_data'),
                invokeTauri('app_build_info'),
                invokeTauri('app_data_directory')
            ]);
            data.set('accounts.json', documents.accounts);
            data.set('settings.json', documents.settings);
            platform.accountsRecovered = documents.accountsRecovered;
            platform.buildInfo = buildInfo;
            platform.dataDirectory = dataDirectory;
            return platform;
        })(),

        readDocument(name) {
            if (!data.has(name)) throw new Error(`Unsupported application data file: ${name}`);
            return data.get(name);
        },

        writeDocument(name, contents) {
            if (!data.has(name)) return Promise.reject(new Error(`Unsupported application data file: ${name}`));
            const previous = writeQueues.get(name) || Promise.resolve();
            const save = previous.catch(() => {}).then(() => invokeTauri('save_document', { name, contents }));
            const queued = save.then(() => {
                data.set(name, contents);
                return true;
            }).catch(error => {
                emitPlatformError(error, `save ${name}`);
                return false;
            });
            writeQueues.set(name, queued);
            return queued;
        },

        async storePassword(accountId, password) {
            await invokeTauri('secure_store_password', { accountId, password });
            return 'os-keyring';
        },

        async deletePassword(accountId) {
            await invokeTauri('secure_delete_password', { accountId });
        },

        async getPassword(accountId) {
            return invokeTauri('secure_get_password', { accountId });
        },

        async getLeagueClientPids() {
            return invokeTauri('league_process_ids');
        },

        async hasLeagueClient() {
            return invokeTauri('league_client_available');
        },

        async launchLeagueClient() {
            return invokeTauri('launch_league_client');
        },

        async lcuRequest(method, endpoint, body = null, timeoutMs = 5000) {
            return invokeTauri('lcu_request', { method, endpoint, body, timeoutMs });
        },

        async riotClientRequest(method, endpoint, body = null, timeoutMs = 5000) {
            return invokeTauri('riot_client_request', { method, endpoint, body, timeoutMs });
        },

        async httpRequest(url, { method = 'GET', headers = {}, body = null } = {}) {
            return invokeTauri('public_http_request', { url, method, headers, body });
        },

        async openDataFolder() {
            return invokeTauri('open_data_folder');
        },

        async showItemInFolder(filePath) {
            return invokeTauri('reveal_data_file', { filePath });
        },

        async openExternal(url) {
            return invokeTauri('open_external', { url });
        },

        async exportAccounts() {
            return invokeTauri('export_accounts');
        },

        async importAccounts() {
            return invokeTauri('import_accounts');
        },

        async writeDebugFile(name, contents) {
            return invokeTauri('write_debug_file', { name, contents });
        },

        async writeClipboard(text) {
            return invokeTauri('native_clipboard_write', { text: String(text) });
        },

        async readClipboard() {
            return invokeTauri('native_clipboard_read');
        },

        async clearClipboard() {
            return invokeTauri('native_clipboard_clear');
        },

        invoke(channel, ...args) {
            if (channel === 'app:build-info') return Promise.resolve(platform.buildInfo);
            if (channel === 'support:open-discord') {
                return platform.openExternal('https://discord.gg/WQU82EZNtD');
            }
            if (channel === 'diagnostics:collect') return invokeTauri('diagnostics_collect');
            if (channel === 'gamer-card:get-assets') {
                return invokeTauri('gamer_card_assets', { championKey: args[0] || null });
            }
            if (channel === 'tray:config') {
                return invokeTauri('configure_tray', { config: args[0] });
            }
            return unsupported(channel);
        },

        send(channel, ...args) {
            if (channel === 'win:minimize') return tauri.window.getCurrentWindow().minimize();
            if (channel === 'win:toggle-maximize') {
                return tauri.window.getCurrentWindow().toggleMaximize();
            }
            if (channel === 'win:close') return tauri.window.getCurrentWindow().close();
            if (channel === 'tray:accounts') {
                return invokeTauri('update_tray_model', { model: args[0] });
            }
            if (channel === 'tray:notify') {
                const notice = args[0] || {};
                return invokeTauri('show_tray_notification', {
                    title: String(notice.title || 'Aurum Accounts'),
                    body: String(notice.body || '')
                });
            }
            if (channel === 'tray:show') {
                const window = tauri.window.getCurrentWindow();
                return window.show().then(() => window.setFocus());
            }
            return unsupported(channel);
        },

        subscribe(channel, handler) {
            if (channel === 'win:state') {
                let active = true;
                const window = tauri.window.getCurrentWindow();
                const refresh = async () => {
                    if (!active) return;
                    const state = {
                        maximized: await window.isMaximized(),
                        fullscreen: await window.isFullscreen()
                    };
                    handler(state);
                };
                void refresh().catch(error => emitPlatformError(error, 'read window state'));
                const unlistenResize = window.onResized(() => {
                    void refresh().catch(error => emitPlatformError(error, 'read window state'));
                });
                return () => {
                    active = false;
                    unlistenResize.then(unlisten => unlisten()).catch(error => {
                        emitPlatformError(error, 'unlisten window resize');
                    });
                };
            }
            return listenTauri(channel, handler);
        },

        on(channel, handler) {
            if (channel === 'win:state') {
                return platform.subscribe(channel, state => handler(null, state));
            }
            return listenTauri(channel, payload => handler(null, payload));
        },

        async windowState() {
            const window = tauri.window.getCurrentWindow();
            return { maximized: await window.isMaximized(), fullscreen: await window.isFullscreen() };
        },

        startWindowDragging() {
            return tauri.window.getCurrentWindow().startDragging();
        },

        runPowerShellStream(mode, loginUser, password, onLine, onExit) {
            const id = crypto.randomUUID();
            let unlistenLine;
            let unlistenExit;
            let closed = false;
            const finish = code => {
                if (closed) return;
                closed = true;
                if (unlistenLine) unlistenLine();
                if (unlistenExit) unlistenExit();
                onExit(code);
            };
            Promise.all([
                tauri.event.listen(`login:line:${id}`, event => { if (!closed) onLine(event.payload); }),
                tauri.event.listen(`login:exit:${id}`, event => finish(Number(event.payload)))
            ]).then(([lineUnlisten, exitUnlisten]) => {
                unlistenLine = lineUnlisten;
                unlistenExit = exitUnlisten;
                if (closed) {
                    unlistenLine();
                    unlistenExit();
                    return;
                }
                return invokeTauri('run_login_flow', { id, mode, loginUser, password });
            }).catch(error => {
                onLine(error && error.message ? error.message : String(error));
                finish(-1);
            });
            return {
                kill() {
                    return invokeTauri('cancel_login_flow', { id });
                }
            };
        },

        async killRiotClient() {
            return invokeTauri('stop_riot_client');
        },

        async openRiotClientProtocol() {
            return platform.openExternal('riotclient://');
        },

        async setStartupSettings(enabled, minimized) {
            return invokeTauri('set_startup_settings', { enabled, minimized });
        },

        async notify(title, body) {
            return invokeTauri('native_notification', { title: String(title), body: String(body) });
        },

        get packaged() {
            return !!(platform.buildInfo && platform.buildInfo.packaged);
        },

        get version() {
            return platform.buildInfo ? platform.buildInfo.version : '';
        }
    };

    window.aurumPlatform = platform;
})();

/**
 * RustyDiscord Electron Preload Bridge
 * Connects Electron's isolated preload context to `rd-electron-napi` while enforcing
 * upstream BetterDiscord's first-party HTTPS origin security gate.
 */

export interface RdNativeBridge {
    isTrustedDiscordOrigin(protocol: string, hostname: string): boolean;
    markRendererHealthy(): boolean;
    listPluginsJson(): unknown[];
    listThemesJson(): unknown[];
    setPluginEnabled(idOrName: string, enabled: boolean): unknown;
    setThemeEnabled(idOrName: string, enabled: boolean): unknown;
    getMergedStylesheet(includeCustomCss: boolean): string;
    updateCustomCss(css: string): unknown;
    dataLoad(pluginName: string, key: string): unknown;
    dataSave(pluginName: string, key: string, value: unknown): boolean;
    dataDelete(pluginName: string, key: string): boolean;
    dataRecache(pluginName: string): { changed: string[]; deleted: string[] };
    settingsGet(file: string, key?: string): unknown;
    settingsSet(file: string, key: string, value: unknown): boolean;
    netFetch(req: {
        url: string;
        method?: string;
        headers?: Record<string, string>;
        body?: number[];
        timeoutMs?: number;
    }): {
        status: number;
        statusText: string;
        headers: Record<string, string>;
        body: number[];
    };
}

export function installPreloadContextBridge(
    contextBridge: { exposeInMainWorld(key: string, api: unknown): void },
    nativeAddon: RdNativeBridge
): void {
    let handedOut = false;

    contextBridge.exposeInMainWorld("BetterDiscordPreload", () => {
        if (handedOut) return null;
        const { protocol, hostname } = window.location;
        if (!nativeAddon.isTrustedDiscordOrigin(protocol, hostname)) {
            return null;
        }
        handedOut = true;
        return nativeAddon;
    });
}

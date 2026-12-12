/**
 * Full `window.BdApi` factory matching BetterDiscord v1.14+ (`new BdApi("MyPlugin")` + static members),
 * delegating persistence, theme compilation, metadata parsing, and CORS-free HTTP to Rust (`rd-electron-napi` + `rd-electron-wasm`).
 */

import { BoundPatcher, Patcher, type WasmPatchTracker } from "./patcher";
import type { RdNativeBridge } from "./preload";
import { ReactUtilsBridge, WebpackBridge } from "./webpack";

export function createBdApiGlobal(native: RdNativeBridge, wasm?: WasmPatchTracker) {
    const patcher = new Patcher(wasm);
    const webpack = new WebpackBridge();
    const reactUtils = new ReactUtilsBridge();
    const styleElements = new Map<string, HTMLStyleElement>();
    const boundedInstances = new Map<string, unknown>();

    const ensureStyleContainer = (): HTMLElement => {
        let container = document.getElementById("bd-styles");
        if (!container) {
            container = document.createElement("bd-styles");
            container.id = "bd-styles";
            document.head.appendChild(container);
        }
        return container;
    };

    const DOM = {
        addStyle(id: string, css: string): void {
            let el = styleElements.get(id);
            if (!el) {
                el = document.createElement("style");
                el.id = `bd-style-${id}`;
                ensureStyleContainer().appendChild(el);
                styleElements.set(id, el);
            }
            el.textContent = css;
        },
        removeStyle(id: string): void {
            const el = styleElements.get(id);
            if (el) {
                el.remove();
                styleElements.delete(id);
            }
        },
        injectStyle(id: string, css: string): void {
            this.addStyle(id, css);
        },
        clearStyle(id: string): void {
            this.removeStyle(id);
        },
        parseHTML(html: string): Node | NodeListOf<ChildNode> {
            const tpl = document.createElement("template");
            tpl.innerHTML = html.trim();
            return tpl.content.childNodes.length === 1
                ? tpl.content.firstChild!
                : tpl.content.childNodes;
        },
    };

    const Data = {
        load<T = unknown>(pluginName: string, key: string): T {
            return native.dataLoad(pluginName, key) as T;
        },
        save(pluginName: string, key: string, value: unknown): void {
            native.dataSave(pluginName, key, value);
        },
        delete(pluginName: string, key: string): void {
            native.dataDelete(pluginName, key);
        },
        recache(pluginName: string): { changed: string[]; deleted: string[] } {
            return native.dataRecache(pluginName);
        },
    };

    const Net = {
        async fetch(url: string, init: RequestInit = {}): Promise<Response> {
            const headers: Record<string, string> = {};
            if (init.headers) {
                new Headers(init.headers).forEach((v, k) => {
                    headers[k] = v;
                });
            }
            let body: number[] | undefined;
            if (typeof init.body === "string") {
                body = Array.from(new TextEncoder().encode(init.body));
            } else if (init.body instanceof Uint8Array) {
                body = Array.from(init.body);
            }
            const res = native.netFetch({
                url,
                method: init.method ?? "GET",
                headers,
                body,
            });
            return new Response(new Uint8Array(res.body), {
                status: res.status,
                statusText: res.statusText,
                headers: res.headers,
            });
        },
    };

    const UI = {
        showToast(content: string, options: { type?: string; timeout?: number } = {}): void {
            const { type = "info", timeout = 3000 } = options;
            let tray = document.getElementById("rd-toast-tray");
            if (!tray) {
                tray = document.createElement("div");
                tray.id = "rd-toast-tray";
                tray.style.cssText =
                    "position:fixed;bottom:24px;right:24px;z-index:99999;display:flex;flex-direction:column;gap:8px;pointer-events:none;";
                document.body.appendChild(tray);
            }
            const toast = document.createElement("div");
            const accent =
                type === "success"
                    ? "#23a55a"
                    : type === "error"
                      ? "#f23f43"
                      : type === "warning"
                        ? "#f0b232"
                        : "#5865f2";
            toast.textContent = content;
            toast.style.cssText = `background:#1e1f22;color:#f2f3f5;border-left:4px solid ${accent};padding:10px 16px;border-radius:6px;font-size:14px;box-shadow:0 8px 24px rgba(0,0,0,0.45);`;
            tray.appendChild(toast);
            setTimeout(() => toast.remove(), timeout);
        },
        alert(title: string, content: string): void {
            console.info(`[RustyDiscord Alert] ${title}: ${content}`);
            this.showToast(`${title}: ${content}`, { type: "info", timeout: 5000 });
        },
    };

    const Logger = {
        log: (module: string, ...data: unknown[]) => console.log(`%c[${module}]`, "color:#5865f2;font-weight:bold;", ...data),
        info: (module: string, ...data: unknown[]) => console.info(`%c[${module}]`, "color:#5865f2;font-weight:bold;", ...data),
        warn: (module: string, ...data: unknown[]) => console.warn(`%c[${module}]`, "color:#f0b232;font-weight:bold;", ...data),
        error: (module: string, ...data: unknown[]) => console.error(`%c[${module}]`, "color:#f23f43;font-weight:bold;", ...data),
        err: (module: string, ...data: unknown[]) => console.error(`%c[${module}]`, "color:#f23f43;font-weight:bold;", ...data),
        debug: (module: string, ...data: unknown[]) => console.debug(`%c[${module}]`, "color:#949ba4;font-weight:bold;", ...data),
    };

    const Plugins = {
        getAll: () => native.listPluginsJson(),
        enable: (idOrName: string) => native.setPluginEnabled(idOrName, true),
        disable: (idOrName: string) => native.setPluginEnabled(idOrName, false),
        isEnabled: (idOrName: string) =>
            (native.listPluginsJson() as Array<{ id: string; meta: { name: string }; enabled: boolean }>).some(
                (p) => (p.id === idOrName || p.meta.name === idOrName) && p.enabled
            ),
        folder: "",
    };

    const Themes = {
        getAll: () => native.listThemesJson(),
        enable: (idOrName: string) => {
            const res = native.setThemeEnabled(idOrName, true);
            DOM.addStyle("__rustydiscord_themes__", native.getMergedStylesheet(true));
            return res;
        },
        disable: (idOrName: string) => {
            const res = native.setThemeEnabled(idOrName, false);
            DOM.addStyle("__rustydiscord_themes__", native.getMergedStylesheet(true));
            return res;
        },
        isEnabled: (idOrName: string) =>
            (native.listThemesJson() as Array<{ id: string; meta: { name: string }; enabled: boolean }>).some(
                (t) => (t.id === idOrName || t.meta.name === idOrName) && t.enabled
            ),
    };

    class BdApiClass {
        static readonly version = "1.14.6-rust.0.1.0";
        static readonly Patcher = patcher;
        static readonly Webpack = webpack;
        static readonly ReactUtils = reactUtils;
        static readonly DOM = DOM;
        static readonly Data = Data;
        static readonly Net = Net;
        static readonly UI = UI;
        static readonly Logger = Logger;
        static readonly Plugins = Plugins;
        static readonly Themes = Themes;

        static get React() {
            return webpack.getByKeys("createElement", "Component");
        }
        static get ReactDOM() {
            return webpack.getByKeys("createPortal", "flushSync");
        }

        // Legacy static helpers preserved for older BD plugins
        static loadData(pluginName: string, key: string) {
            return Data.load(pluginName, key);
        }
        static saveData(pluginName: string, key: string, value: unknown) {
            Data.save(pluginName, key, value);
        }
        static deleteData(pluginName: string, key: string) {
            Data.delete(pluginName, key);
        }
        static injectCSS(id: string, css: string) {
            DOM.addStyle(id, css);
        }
        static clearCSS(id: string) {
            DOM.removeStyle(id);
        }
        static showToast(content: string, options?: { type?: string; timeout?: number }) {
            UI.showToast(content, options);
        }
        static findModule(filter: (exp: any) => boolean) {
            return webpack.getModule(filter);
        }
        static findModuleByProps(...props: string[]) {
            return webpack.getByKeys(...props);
        }

        constructor(pluginName?: string) {
            if (!pluginName || typeof pluginName !== "string") {
                return BdApiClass as unknown as BdApiClass;
            }
            if (boundedInstances.has(pluginName)) {
                return boundedInstances.get(pluginName) as BdApiClass;
            }

            const scopedPatcher = new BoundPatcher(patcher, pluginName);
            const scopedData = {
                load: <T = unknown>(key: string): T => Data.load<T>(pluginName, key),
                save: (key: string, value: unknown) => Data.save(pluginName, key, value),
                delete: (key: string) => Data.delete(pluginName, key),
                recache: () => Data.recache(pluginName),
            };
            const scopedDom = {
                ...DOM,
                addStyle: (css: string) => DOM.addStyle(pluginName, css),
                removeStyle: () => DOM.removeStyle(pluginName),
            };
            const scopedLogger = {
                log: (...d: unknown[]) => Logger.log(pluginName, ...d),
                info: (...d: unknown[]) => Logger.info(pluginName, ...d),
                warn: (...d: unknown[]) => Logger.warn(pluginName, ...d),
                error: (...d: unknown[]) => Logger.error(pluginName, ...d),
                err: (...d: unknown[]) => Logger.err(pluginName, ...d),
                debug: (...d: unknown[]) => Logger.debug(pluginName, ...d),
            };

            Object.defineProperties(this, {
                version: { get: () => BdApiClass.version },
                React: { get: () => BdApiClass.React },
                ReactDOM: { get: () => BdApiClass.ReactDOM },
                Webpack: { get: () => webpack },
                ReactUtils: { get: () => reactUtils },
                Patcher: { get: () => scopedPatcher },
                Data: { get: () => scopedData },
                DOM: { get: () => scopedDom },
                Net: { get: () => Net },
                UI: { get: () => UI },
                Logger: { get: () => scopedLogger },
                Plugins: { get: () => Plugins },
                Themes: { get: () => Themes },
            });

            boundedInstances.set(pluginName, this);
        }
    }

    // Apply initial merged themes + custom CSS and mark boot healthy
    DOM.addStyle("__rustydiscord_themes__", native.getMergedStylesheet(true));
    native.markRendererHealthy();

    Object.freeze(BdApiClass);
    Object.freeze(BdApiClass.prototype);
    return BdApiClass;
}

/**
 * `BdApi.Webpack` & `BdApi.ReactUtils` compatibility layer for Discord Electron builds.
 */

export type ModuleFilter = (exports: any, module?: any, id?: string) => boolean;

export interface WebpackRequire {
    c: Record<string, { id: string; loaded: boolean; exports: any }>;
    m: Record<string, (...args: any[]) => any>;
}

declare global {
    interface Window {
        webpackChunkdiscord_app?: Array<[unknown[], Record<string, unknown>, (req: WebpackRequire) => void]>;
        BdApi?: unknown;
    }
}

export class WebpackBridge {
    private wpRequire: WebpackRequire | null = null;

    public readonly Filters = {
        byKeys: (...keys: string[]): ModuleFilter => (exp) =>
            Boolean(exp && typeof exp === "object" && keys.every((k) => k in exp)),
        byPrototypeKeys: (...keys: string[]): ModuleFilter => (exp) =>
            Boolean(exp?.prototype && keys.every((k) => k in exp.prototype)),
        byStrings: (...strings: string[]): ModuleFilter => (exp) => {
            if (typeof exp !== "function") return false;
            const src = Function.prototype.toString.call(exp);
            return strings.every((s) => src.includes(s));
        },
        byStoreName: (name: string): ModuleFilter => (exp) =>
            Boolean(exp?._dispatchToken && exp?.getName?.() === name),
    };

    public readonly Stores: Record<string, any> = new Proxy(
        {},
        {
            get: (_target, prop) => {
                if (typeof prop !== "string") return undefined;
                return this.getStore(prop);
            },
        }
    );

    private ensureRequire(): WebpackRequire | null {
        if (this.wpRequire) return this.wpRequire;
        const chunk = window.webpackChunkdiscord_app;
        if (!Array.isArray(chunk)) return null;

        chunk.push([
            [Symbol("rustydiscord")],
            {},
            (req: WebpackRequire) => {
                this.wpRequire = req;
            },
        ]);
        chunk.pop();
        return this.wpRequire;
    }

    public getModule<T = any>(
        filter: ModuleFilter,
        options: { first?: boolean; defaultExport?: boolean; searchExports?: boolean } = {}
    ): T | T[] | undefined {
        const { first = true, defaultExport = true, searchExports = false } = options;
        const req = this.ensureRequire();
        if (!req?.c) return first ? undefined : [];

        const matches: T[] = [];
        for (const id of Object.keys(req.c)) {
            const mod = req.c[id];
            const exp = mod?.exports;
            if (!exp) continue;

            if (filter(exp, mod, id)) {
                matches.push(exp);
                if (first) return exp;
                continue;
            }
            if (exp.default && filter(exp.default, mod, id)) {
                const picked = defaultExport ? exp.default : exp;
                matches.push(picked);
                if (first) return picked;
                continue;
            }
            if (searchExports && typeof exp === "object") {
                for (const key of Object.keys(exp)) {
                    const sub = exp[key];
                    if (sub && filter(sub, mod, id)) {
                        matches.push(sub);
                        if (first) return sub;
                    }
                }
            }
        }
        return first ? undefined : matches;
    }

    public getModules<T = any>(filter: ModuleFilter): T[] {
        return (this.getModule<T>(filter, { first: false }) as T[]) ?? [];
    }

    public getByKeys<T = any>(...keys: string[]): T | undefined {
        return this.getModule<T>(this.Filters.byKeys(...keys)) as T | undefined;
    }

    public getByProps<T = any>(...props: string[]): T | undefined {
        return this.getByKeys<T>(...props);
    }

    public getByPrototypeKeys<T = any>(...keys: string[]): T | undefined {
        return this.getModule<T>(this.Filters.byPrototypeKeys(...keys)) as T | undefined;
    }

    public getByStrings<T = any>(...strings: string[]): T | undefined {
        return this.getModule<T>(this.Filters.byStrings(...strings), { searchExports: true }) as
            | T
            | undefined;
    }

    public getStore<T = any>(name: string): T | undefined {
        return this.getModule<T>(this.Filters.byStoreName(name)) as T | undefined;
    }
}

export class ReactUtilsBridge {
    public getInternalInstance(node: Element | null | undefined): any {
        if (!node) return undefined;
        const record = node as unknown as Record<string, any>;
        const key = Object.keys(record).find(
            (k) => k.startsWith("__reactFiber$") || k.startsWith("__reactInternalInstance$")
        );
        return key ? record[key] : undefined;
    }

    public getOwnerInstance(
        node: Element | null | undefined,
        options: { include?: string[]; exclude?: string[]; filter?: (inst: any) => boolean } = {}
    ): any {
        const { include, exclude = ["Popout", "Tooltip", "Scroller", "BackgroundFlash"], filter } =
            options;
        let curr = this.getInternalInstance(node);
        while (curr) {
            const stateNode = curr.stateNode;
            if (stateNode && !(stateNode instanceof Element)) {
                const name: string | undefined = curr.type?.displayName ?? curr.type?.name;
                const passesFilter = filter
                    ? filter(stateNode)
                    : include
                      ? Boolean(name && include.includes(name))
                      : Boolean(!name || !exclude.includes(name));
                if (passesFilter) return stateNode;
            }
            curr = curr.return;
        }
        return null;
    }
}

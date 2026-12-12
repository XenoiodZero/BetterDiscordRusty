/**
 * `BdApi.Patcher` & `BoundPatcher` implementation backed by `rd-electron-wasm` patch bookkeeping.
 */

export type BeforeCallback = (thisObject: unknown, args: unknown[]) => void;
export type InsteadCallback = (
    thisObject: unknown,
    args: unknown[],
    originalFunction: (...fnArgs: unknown[]) => unknown
) => unknown;
export type AfterCallback = (
    thisObject: unknown,
    args: unknown[],
    returnValue: unknown
) => unknown;

export interface WasmPatchTracker {
    registerPatchRecord(caller: string, targetLabel: string, method: string, phase: string): bigint;
    unregisterPatchRecord(id: bigint): boolean;
    drainCallerPatches(caller: string): BigUint64Array;
}

interface MethodWrapperState {
    original: (...args: unknown[]) => unknown;
    before: Map<bigint, { caller: string; cb: BeforeCallback }>;
    instead: Map<bigint, { caller: string; cb: InsteadCallback }>;
    after: Map<bigint, { caller: string; cb: AfterCallback }>;
    restore: () => void;
}

export class Patcher {
    private targets = new WeakMap<object, Map<string, MethodWrapperState>>();
    private idToUnpatch = new Map<bigint, () => void>();
    private localCounter = 0n;

    constructor(private wasmTracker?: WasmPatchTracker) {}

    private allocateId(caller: string, label: string, method: string, phase: string): bigint {
        if (this.wasmTracker) {
            return this.wasmTracker.registerPatchRecord(caller, label, method, phase);
        }
        this.localCounter += 1n;
        return this.localCounter;
    }

    private ensureWrapped(target: Record<string, unknown>, method: string): MethodWrapperState {
        let methodMap = this.targets.get(target);
        if (!methodMap) {
            methodMap = new Map();
            this.targets.set(target, methodMap);
        }

        let state = methodMap.get(method);
        if (state) return state;

        const original = target[method];
        if (typeof original !== "function") {
            throw new TypeError(`[RustyDiscord Patcher] Target property '${method}' is not a function`);
        }

        const newState: MethodWrapperState = {
            original: original as (...args: unknown[]) => unknown,
            before: new Map(),
            instead: new Map(),
            after: new Map(),
            restore: () => {
                target[method] = original;
                methodMap?.delete(method);
            },
        };

        const patched = function (this: unknown, ...args: unknown[]): unknown {
            for (const { cb } of newState.before.values()) {
                try {
                    cb(this, args);
                } catch (err) {
                    console.error("[RustyDiscord Patcher] Error in before patch:", err);
                }
            }

            let runner: (...fnArgs: unknown[]) => unknown = (...fnArgs) =>
                newState.original.apply(this, fnArgs);

            for (const { cb } of newState.instead.values()) {
                const prev = runner;
                runner = (...fnArgs) => cb(this, fnArgs, prev);
            }

            let retVal = runner(...args);

            for (const { cb } of newState.after.values()) {
                try {
                    const modified = cb(this, args, retVal);
                    if (typeof modified !== "undefined") {
                        retVal = modified;
                    }
                } catch (err) {
                    console.error("[RustyDiscord Patcher] Error in after patch:", err);
                }
            }

            return retVal;
        };

        Object.assign(patched, original);
        Object.defineProperty(patched, "toString", {
            value: () => original.toString(),
            configurable: true,
        });

        target[method] = patched;
        methodMap.set(method, newState);
        return newState;
    }

    public before(
        caller: string,
        target: Record<string, unknown>,
        method: string,
        callback: BeforeCallback
    ): () => void {
        const state = this.ensureWrapped(target, method);
        const id = this.allocateId(caller, target.constructor?.name ?? "Object", method, "before");
        state.before.set(id, { caller, cb: callback });
        const unpatch = () => {
            state.before.delete(id);
            this.idToUnpatch.delete(id);
            this.wasmTracker?.unregisterPatchRecord(id);
            if (state.before.size === 0 && state.instead.size === 0 && state.after.size === 0) {
                state.restore();
            }
        };
        this.idToUnpatch.set(id, unpatch);
        return unpatch;
    }

    public instead(
        caller: string,
        target: Record<string, unknown>,
        method: string,
        callback: InsteadCallback
    ): () => void {
        const state = this.ensureWrapped(target, method);
        const id = this.allocateId(caller, target.constructor?.name ?? "Object", method, "instead");
        state.instead.set(id, { caller, cb: callback });
        const unpatch = () => {
            state.instead.delete(id);
            this.idToUnpatch.delete(id);
            this.wasmTracker?.unregisterPatchRecord(id);
            if (state.before.size === 0 && state.instead.size === 0 && state.after.size === 0) {
                state.restore();
            }
        };
        this.idToUnpatch.set(id, unpatch);
        return unpatch;
    }

    public after(
        caller: string,
        target: Record<string, unknown>,
        method: string,
        callback: AfterCallback
    ): () => void {
        const state = this.ensureWrapped(target, method);
        const id = this.allocateId(caller, target.constructor?.name ?? "Object", method, "after");
        state.after.set(id, { caller, cb: callback });
        const unpatch = () => {
            state.after.delete(id);
            this.idToUnpatch.delete(id);
            this.wasmTracker?.unregisterPatchRecord(id);
            if (state.before.size === 0 && state.instead.size === 0 && state.after.size === 0) {
                state.restore();
            }
        };
        this.idToUnpatch.set(id, unpatch);
        return unpatch;
    }

    public unpatchAll(caller: string): void {
        if (this.wasmTracker) {
            const ids = this.wasmTracker.drainCallerPatches(caller);
            for (const id of ids) {
                this.idToUnpatch.get(id)?.();
            }
            return;
        }
        for (const unpatch of [...this.idToUnpatch.values()]) {
            unpatch();
        }
    }
}

export class BoundPatcher {
    constructor(private root: Patcher, private pluginName: string) {}

    before(target: Record<string, unknown>, method: string, cb: BeforeCallback): () => void {
        return this.root.before(this.pluginName, target, method, cb);
    }
    instead(target: Record<string, unknown>, method: string, cb: InsteadCallback): () => void {
        return this.root.instead(this.pluginName, target, method, cb);
    }
    after(target: Record<string, unknown>, method: string, cb: AfterCallback): () => void {
        return this.root.after(this.pluginName, target, method, cb);
    }
    unpatchAll(): void {
        this.root.unpatchAll(this.pluginName);
    }
}

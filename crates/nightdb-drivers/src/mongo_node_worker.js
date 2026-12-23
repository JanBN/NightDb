"use strict";

const vm = require("vm");
const net = require("net");
const path = require("path");
const crypto = require("crypto");
const { createRequire } = require("module");
const { Worker, isMainThread, parentPort, workerData } = require("worker_threads");

if (!isMainThread) {
    // I/O worker thread: maintains a single persistent TCP connection to RustDB.
    const { port, ctrlSab, dataSab } = workerData;
    const ctrl = new Int32Array(ctrlSab);
    const dataBuf = Buffer.from(dataSab);
    const sock = net.connect({ host: "127.0.0.1", port });
    let pendingBuf = "";
    const queue = [];
    let waitingInit = false;

    function deliverPayload(jsonLine) {
        const bytes = Buffer.from(jsonLine, "utf8");
        const chunkCap = dataBuf.length;
        let offset = 0;
        while (offset < bytes.length || (bytes.length === 0 && offset === 0)) {
            const end = Math.min(offset + chunkCap, bytes.length);
            const len = end - offset;
            if (len > 0) {
                bytes.copy(dataBuf, 0, offset, end);
            }
            const hasMore = end < bytes.length ? 1 : 0;
            Atomics.store(ctrl, 1, len);
            Atomics.store(ctrl, 2, hasMore);
            Atomics.store(ctrl, 0, 1);
            Atomics.notify(ctrl, 0);
            if (!hasMore) break;
            offset = end;
            // Wait for main thread to consume this chunk before writing next.
            Atomics.wait(ctrl, 0, 1);
        }
    }

    sock.on("data", (chunk) => {
        pendingBuf += chunk.toString("utf8");
        let nl;
        while ((nl = pendingBuf.indexOf("\n")) !== -1) {
            const line = pendingBuf.slice(0, nl);
            pendingBuf = pendingBuf.slice(nl + 1);
            if (line.length > 0) {
                deliverPayload(line);
            }
        }
    });

    sock.on("error", (err) => {
        deliverPayload(JSON.stringify({ ok: false, error: String(err) }));
    });

    parentPort.on("message", (msg) => {
        if (sock.writable) {
            sock.write(JSON.stringify(msg) + "\n");
        }
    });
} else {
    const port = parseInt(process.env.NIGHTDB_BRIDGE_PORT || "0", 10);
    const isDebug = process.env.NIGHTDB_DEBUG === "1";

    const ctrlSab = new SharedArrayBuffer(16);
    const dataSab = new SharedArrayBuffer(1024 * 1024); // 1 MB chunk buffer
    const ctrl = new Int32Array(ctrlSab);
    const dataBuf = Buffer.from(dataSab);

    const ioWorker = new Worker(__filename, {
        workerData: { port, ctrlSab, dataSab },
    });
    ioWorker.unref();

    let nextReqId = 1;

    function bridgeCall(payload) {
        const id = nextReqId++;
        Atomics.store(ctrl, 0, 0);
        ioWorker.postMessage({ id, ...payload });
        const chunks = [];
        for (;;) {
            Atomics.wait(ctrl, 0, 0);
            const len = Atomics.load(ctrl, 1);
            const hasMore = Atomics.load(ctrl, 2);
            if (len > 0) {
                chunks.push(Buffer.from(dataBuf.subarray(0, len)));
            }
            if (hasMore) {
                Atomics.store(ctrl, 0, 0);
                Atomics.notify(ctrl, 0);
            } else {
                Atomics.store(ctrl, 0, 0);
                break;
            }
        }
        const raw = Buffer.concat(chunks).toString("utf8");
        return JSON.parse(raw);
    }

    // Fetch user script from RustDB before starting inspector wait.
    const initResp = bridgeCall({ type: "get_script" });
    if (!initResp.ok) {
        process.stderr.write("Failed to fetch script: " + (initResp.error || "unknown") + "\n");
        process.exit(1);
    }
    const userScript = initResp.script || "";

    function formatArg(a) {
        if (a === undefined) return "undefined";
        if (a === null) return "null";
        if (typeof a === "object") {
            try {
                return JSON.stringify(a);
            } catch (_) {
                return String(a);
            }
        }
        return String(a);
    }

    function sendLog(args) {
        const line = args.map(formatArg).join(" ");
        bridgeCall({ type: "log", line });
    }

    function randomObjectIdHex() {
        const ts = Math.floor(Date.now() / 1000).toString(16).padStart(8, "0");
        const rnd = crypto.randomBytes(8).toString("hex");
        return ts + rnd;
    }

    const userScriptFilename = path.join(process.cwd(), "nightdb_query.js");
    const userRequire = createRequire(userScriptFilename);

    let execCount = 0;

    // Sends the value of one top-level statement as its own result. Statements that did
    // not touch the database are skipped, except for the last one.
    function statementOutput(mark, isLast, value) {
        if (value && typeof value === "object" && value.__nightdb_cursor && typeof value.toArray === "function") {
            value = value.toArray();
        }
        if (value === undefined || (value && typeof value.then === "function")) return value;
        if (execCount === mark && !(isLast && value !== null)) return value;
        const serialized = JSON.stringify(value);
        if (serialized !== undefined) {
            bridgeCall({ type: "output", value: JSON.parse(serialized) });
        }
        return value;
    }

    const sandbox = {
        __ndb_mark() {
            bridgeCall({ type: "mark" });
            return execCount;
        },
        __ndb_out: statementOutput,
        require: userRequire,
        __filename: userScriptFilename,
        __dirname: process.cwd(),
        Buffer,
        process,
        setTimeout,
        clearTimeout,
        setInterval,
        clearInterval,
        setImmediate,
        clearImmediate,
        queueMicrotask,
        URL,
        URLSearchParams,
        TextEncoder,
        TextDecoder,
        ...(typeof globalThis.fetch === "function" ? { fetch: globalThis.fetch } : {}),
        ObjectId(hex) {
            return { $oid: hex !== undefined ? String(hex) : randomObjectIdHex() };
        },
        ISODate(iso) {
            return { $date: iso !== undefined ? String(iso) : new Date().toISOString() };
        },
        NumberLong(v) {
            return { $numberLong: String(v) };
        },
        NumberDecimal(v) {
            return { $numberDecimal: String(v) };
        },
        UUID(s) {
            return s !== undefined ? String(s) : crypto.randomUUID();
        },
        print(...args) {
            sendLog(args);
        },
        console: {
            log: (...args) => sendLog(args),
            info: (...args) => sendLog(args),
            warn: (...args) => sendLog(args),
            error: (...args) => sendLog(args),
            debug: (...args) => sendLog(args),
        },
        __nightdb_exec(dbName, collName, op, argsJson) {
            execCount++;
            const resp = bridgeCall({
                type: "exec",
                db: dbName || "",
                coll: collName || "",
                op,
                args: argsJson || "[]",
            });
            if (!resp.ok) {
                throw new Error(resp.error || "MongoDB operation failed");
            }
            return resp.data;
        },
    };

    const context = vm.createContext(sandbox);

    const bootstrap = `
        (function() {
            // JSON.stringify s Date -> $date, aby sa dátumy v dotazoch posielali ako BSON Date (nie ako text)
            function __ejsonStr(v) {
                return JSON.stringify(v, function (k, val) {
                    const raw = this[k];
                    return (raw instanceof Date) ? { $date: raw.toISOString() } : val;
                });
            }
            function makeCursor(dbName, collName, filter, proj) {
                const state = {
                    filter: filter || {},
                    projection: proj || null,
                    sort: null,
                    skip: null,
                    limit: null
                };
                const cursor = {
                    sort(s) { state.sort = s; return cursor; },
                    skip(n) { state.skip = n; return cursor; },
                    limit(n) { state.limit = n; return cursor; },
                    projection(p) { state.projection = p; return cursor; },
                    toArray() {
                        return __nightdb_exec(dbName, collName, "find", __ejsonStr(Object.assign({}, state, { limit: state.limit === null ? 0 : state.limit })));
                    },
                    forEach(fn) {
                        const rows = cursor.toArray();
                        for (let i = 0; i < rows.length; i++) fn(rows[i], i);
                    },
                    map(fn) {
                        return cursor.toArray().map(fn);
                    },
                    count() {
                        return __nightdb_exec(dbName, collName, "countDocuments", __ejsonStr([state.filter]));
                    },
                    pretty() {
                        return cursor;
                    },
                    toJSON() {
                        return cursor.toArray();
                    }
                };
                Object.defineProperty(cursor, "__nightdb_cursor", { value: true, enumerable: false });
                return cursor;
            }

            function makeCollection(dbName, collName) {
                return {
                    find(filter, proj) { return makeCursor(dbName, collName, filter, proj); },
                    bulkWrite(ops) {
                        const self = this;
                        const res = { ok: 1, insertedCount: 0, matchedCount: 0, modifiedCount: 0, deletedCount: 0, upsertedCount: 0 };
                        (ops || []).forEach(function (op) {
                            const kind = Object.keys(op)[0];
                            const a = op[kind];
                            let r;
                            if (kind === "insertOne") { self.insertOne(a.document); res.insertedCount += 1; return; }
                            if (kind === "updateOne") r = self.updateOne(a.filter, a.update, { upsert: !!a.upsert });
                            else if (kind === "updateMany") r = self.updateMany(a.filter, a.update, { upsert: !!a.upsert });
                            else if (kind === "replaceOne") r = self.replaceOne(a.filter, a.replacement, { upsert: !!a.upsert });
                            else if (kind === "deleteOne") { r = self.deleteOne(a.filter); res.deletedCount += (r && r.deletedCount) || 0; return; }
                            else if (kind === "deleteMany") { r = self.deleteMany(a.filter); res.deletedCount += (r && r.deletedCount) || 0; return; }
                            else throw new Error("bulkWrite: nepodporovana operacia " + kind);
                            res.matchedCount += (r && r.matchedCount) || 0;
                            res.modifiedCount += (r && r.modifiedCount) || 0;
                            if (r && r.upsertedId) res.upsertedCount += 1;
                        });
                        return res;
                    },
                    findOne(filter, proj) {
                        return __nightdb_exec(dbName, collName, "findOne", __ejsonStr([filter || {}, proj || null]));
                    },
                    countDocuments(filter) {
                        return __nightdb_exec(dbName, collName, "countDocuments", __ejsonStr([filter || {}]));
                    },
                    estimatedDocumentCount() {
                        return __nightdb_exec(dbName, collName, "estimatedDocumentCount", "[]");
                    },
                    aggregate(pipeline) {
                        return __nightdb_exec(dbName, collName, "aggregate", __ejsonStr([pipeline || []]));
                    },
                    insertOne(doc) {
                        return __nightdb_exec(dbName, collName, "insertOne", __ejsonStr([doc]));
                    },
                    insertMany(docs) {
                        return __nightdb_exec(dbName, collName, "insertMany", __ejsonStr([docs]));
                    },
                    updateOne(filter, update, opts) {
                        return __nightdb_exec(dbName, collName, "updateOne", __ejsonStr([filter, update, opts || {}]));
                    },
                    updateMany(filter, update, opts) {
                        return __nightdb_exec(dbName, collName, "updateMany", __ejsonStr([filter, update, opts || {}]));
                    },
                    replaceOne(filter, replacement, opts) {
                        return __nightdb_exec(dbName, collName, "replaceOne", __ejsonStr([filter, replacement, opts || {}]));
                    },
                    deleteOne(filter) {
                        return __nightdb_exec(dbName, collName, "deleteOne", __ejsonStr([filter || {}]));
                    },
                    deleteMany(filter) {
                        return __nightdb_exec(dbName, collName, "deleteMany", __ejsonStr([filter || {}]));
                    },
                    createIndex(keys, opts) {
                        return __nightdb_exec(dbName, collName, "createIndex", __ejsonStr([keys, opts || {}]));
                    },
                    dropIndex(name) {
                        return __nightdb_exec(dbName, collName, "dropIndex", __ejsonStr([name]));
                    },
                    getIndexes() {
                        return __nightdb_exec(dbName, collName, "getIndexes", "[]");
                    },
                    drop() {
                        return __nightdb_exec(dbName, collName, "drop", "[]");
                    }
                };
            }

            function makeDb(dbName) {
                const base = {
                    getCollection(name) { return makeCollection(dbName, name); },
                    getSiblingDB(other) { return makeDb(other); },
                    getCollectionNames() {
                        return __nightdb_exec(dbName, "", "listCollectionNames", "[]");
                    }
                };
                return new Proxy(base, {
                    get(target, prop) {
                        if (prop in target) return target[prop];
                        if (typeof prop === "string") return makeCollection(dbName, prop);
                        return undefined;
                    }
                });
            }

            globalThis.global = globalThis;
            globalThis.db = makeDb("");
        })();
    `;

    vm.runInContext(bootstrap, context, { filename: "nightdb_bootstrap.js" });

    if (isDebug) {
        const inspector = require("inspector");
        inspector.open(0, "127.0.0.1", true);
        vm.runInContext("debugger;", context, { filename: "__nightdb_entry.js" });
    }

    function compileUserScript(source) {
        try {
            return new vm.Script(source, {
                filename: "nightdb_query.js",
                lineOffset: 0,
                columnOffset: 0,
            });
        } catch (err) {
            // Support top-level `await` by wrapping in an async IIFE when V8 rejects top-level await.
            if (
                err instanceof SyntaxError &&
                /await is only valid in async/i.test(err.message)
            ) {
                const wrapped = `(async () => {\n${source}\n})()`;
                return new vm.Script(wrapped, {
                    filename: "nightdb_query.js",
                    lineOffset: -1,
                    columnOffset: 0,
                });
            }
            throw err;
        }
    }

    (async () => {
        try {
            const script = compileUserScript(userScript);
            let val = script.runInContext(context, { displayErrors: false });
            if (
                val &&
                (typeof val === "object" || typeof val === "function") &&
                typeof val.then === "function"
            ) {
                val = await val;
            }
            if (val && typeof val === "object" && val.__nightdb_cursor) {
                val = val.toArray();
            }
            const serialized = val === undefined ? undefined : JSON.stringify(val);
            const jsonVal = serialized === undefined ? null : JSON.parse(serialized);
            bridgeCall({ type: "result", ok: true, value: jsonVal });
            if (isDebug) {
                try { require("inspector").close(); } catch (_) {}
            }
            process.exit(0);
        } catch (err) {
            const msg = err && err.stack ? String(err.stack) : String(err);
            bridgeCall({ type: "result", ok: false, error: msg });
            if (isDebug) {
                try { require("inspector").close(); } catch (_) {}
            }
            process.exit(0);
        }
    })();
}

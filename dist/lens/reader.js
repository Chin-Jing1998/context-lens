import * as fs from 'node:fs';
import * as readline from 'node:readline';
import { createRequire } from 'node:module';
import { sanitizeDisplayText } from '../utils/sanitize.js';
import { CATEGORIES, tokenNumber } from './context.js';
import { mergeCumulative, mergeRequests, normalizeUsage, TOKEN_KEYS } from './usage.js';
import { record } from './settings.js';
import { ClaudeContext } from './claude-context.js';
import { ActivityReader } from './activity.js';
import { TimingReader } from './timing.js';
import { PromptWindow } from './prompt-window.js';
import { ClaudeDetailsReader } from './claude-details.js';
import { codexQuota } from './quota.js';
import { sessionTitle } from './sessions.js';
let tokenizer;
const require = createRequire(import.meta.url);
function estimate(text, source, at) {
    if (typeof text !== 'string' || !text || text.length > 2_000_000)
        return undefined;
    tokenizer ??= require('js-tiktoken').getEncoding('o200k_base');
    return { tokens: tokenizer.encode(text, [], []).length, accuracy: 'estimated', source: `${source}; approximate o200k_base encoding`, at };
}
const display = (value, max = 160) => typeof value === 'string' ? sanitizeDisplayText(value).slice(0, max) : '';
const timestamp = (value, fallback) => {
    const reported = typeof value === 'string' ? Date.parse(value) : NaN;
    const time = Number.isFinite(reported) ? reported : Date.parse(fallback);
    return Number.isFinite(time) ? new Date(time).toISOString() : fallback;
};
/** Only a local /context command's output is a diagnostic, never assistant/tool prose. */
function contextDiagnostic(text, at) {
    if (typeof text !== 'string' || !text.trimStart().startsWith('<local-command-stdout>'))
        return {};
    text = sanitizeDisplayText(text);
    const result = {};
    for (const [id, label] of CATEGORIES) {
        const name = id === 'messages' ? '(?:Messages|Conversation)' : label;
        const m = new RegExp(`${name}\\s*(?:[:|]\\s*)?([\\d,.]+\\s*[kKmM]?)\\s*(?:tokens|[|\\(])`, 'i').exec(text);
        if (!m)
            continue;
        const raw = m[1].replaceAll(',', '').replaceAll(' ', '');
        const value = Number(raw.replace(/[kKmM]$/, '')) * (/m$/i.test(raw) ? 1e6 : /k$/i.test(raw) ? 1e3 : 1);
        if (tokenNumber(value) !== null)
            result[id] = { tokens: value, source: 'Claude /context diagnostic (rounded display)', accuracy: 'reported', at };
    }
    return result;
}
export async function parseEvents(info, events, options = {}) {
    const result = { info: { ...info }, requests: [], used: null, capacity: null,
        categories: {}, runtime: {}, warnings: [], complete: true, compacted: false };
    const fallbackModel = info.model === '<synthetic>' || info.model === 'unknown' ? '' : info.model;
    let model = '';
    const claudeContext = new ClaudeContext(estimate);
    const activity = options.usageOnly ? undefined : new ActivityReader(info);
    const timing = options.usageOnly ? undefined : new TimingReader(info);
    const prompt = options.usageOnly ? undefined : new PromptWindow(info, estimate);
    const details = !options.usageOnly && info.client === 'claude' ? new ClaudeDetailsReader() : undefined;
    const seenClaudeEvents = new Set();
    let ownTurn = !info.parentId;
    let legacy;
    let legacyBaseline;
    let modernTotal;
    const legacyRequests = [];
    const seen = new Set();
    const codexLimits = new Map();
    let lastContextId = '';
    let claudeContextId = '';
    let awaitingCodexUsage = false;
    let customTitle, aiTitle;
    for await (const value of events) {
        const entry = record(value);
        const at = timestamp(entry.timestamp, info.updatedAt);
        const timestampKnown = typeof entry.timestamp === 'string' && Number.isFinite(Date.parse(entry.timestamp));
        if (info.client === 'claude') {
            if (entry.isSidechain === true && !info.parentId)
                continue;
            const owner = entry.sessionId ?? entry.session_id;
            if (typeof owner === 'string' && owner !== info.id && !info.parentId)
                continue;
            if (!info.parentId) {
                if (entry.type === 'custom-title')
                    customTitle = sessionTitle(entry.customTitle) ?? customTitle;
                if (entry.type === 'ai-title')
                    aiTitle = sessionTitle(entry.aiTitle) ?? aiTitle;
            }
            if (entry.type !== 'assistant' && typeof entry.uuid === 'string') {
                if (seenClaudeEvents.has(entry.uuid))
                    continue;
                seenClaudeEvents.add(entry.uuid);
            }
            activity?.accept(entry, true);
            timing?.accept(entry, true);
            details?.accept(entry);
            if (entry.type === 'system' && entry.subtype === 'compact_boundary') {
                const preserved = record(record(entry.compactMetadata).preservedMessages);
                const ids = [preserved.uuids, preserved.allUuids].flatMap(v => Array.isArray(v) ? v.filter(id => typeof id === 'string') : []);
                claudeContext.reset(result.categories, ids);
                prompt?.reset(ids);
                claudeContextId = '';
                result.used = null;
                result.at = at;
                result.buffer = undefined;
                result.compacted = true;
            }
            if (entry.type === 'attachment') {
                const attachment = record(entry.attachment);
                if (attachment.type === 'model') {
                    const next = display(record(attachment.identity).modelId);
                    if (next && next !== '<synthetic>') {
                        if (model && next !== model) {
                            claudeContext.reset(result.categories);
                            prompt?.invalidate();
                            result.used = null;
                            result.capacity = null;
                            result.buffer = undefined;
                            result.at = at;
                            claudeContextId = '';
                        }
                        model = next;
                    }
                }
                if (!options.usageOnly) {
                    claudeContext.apply(attachment, at, result.categories, typeof entry.uuid === 'string' ? entry.uuid : undefined);
                    prompt?.claude(entry, at);
                }
                continue;
            }
            if (!options.usageOnly && entry.type === 'system' && entry.subtype === 'local_command' && record(entry.commandRun).command === 'context') {
                const diagnostic = record(entry.contextUsage);
                if (tokenNumber(diagnostic.total_tokens) !== null) {
                    if (diagnostic.model && model && diagnostic.model !== model)
                        claudeContext.reset(result.categories);
                    result.categories = {};
                    result.buffer = undefined;
                    prompt?.diagnostic();
                    claudeContextId = '';
                    result.used = diagnostic.total_tokens;
                    result.capacity = tokenNumber(diagnostic.raw_max_tokens);
                    result.at = at;
                    result.compacted = false;
                    model = display(diagnostic.model) || model;
                    for (const item of Array.isArray(diagnostic.categories) ? diagnostic.categories : []) {
                        const category = CATEGORIES.find(([id, label]) => label.toLowerCase() === String(item?.name).toLowerCase()
                            || (id === 'messages' && item?.name === 'Messages'));
                        if (!category || tokenNumber(item.tokens) === null)
                            continue;
                        const measurement = { tokens: item.tokens, accuracy: 'reported', source: 'Claude /context structured contextUsage', at };
                        if (category[0] === 'buffer')
                            result.buffer = { ...measurement, placement: 'inside' };
                        else if (!['free', 'unclassified'].includes(category[0]))
                            result.categories[category[0]] = measurement;
                    }
                }
            }
            if (!options.usageOnly && entry.type === 'user') {
                prompt?.claude(entry, at);
                const diagnostic = contextDiagnostic(record(entry.message).content, at);
                if (Object.keys(diagnostic).length) {
                    prompt?.diagnostic();
                    claudeContextId = '';
                    result.categories = diagnostic;
                    result.buffer = diagnostic.buffer ? { ...diagnostic.buffer, placement: 'inside' } : undefined;
                    delete result.categories.buffer;
                    delete result.categories.free;
                    delete result.categories.unclassified;
                }
            }
            if (entry.type !== 'assistant')
                continue;
            const message = record(entry.message);
            if (message.model === '<synthetic>' || entry.isApiErrorMessage === true || entry.error)
                continue;
            const id = display(message.id || entry.requestId, 200);
            const nextModel = display(message.model) || model || fallbackModel;
            if (!options.usageOnly) {
                const effort = display(entry.effort, 32), advisorModel = display(entry.advisorModel, 64);
                if (effort || advisorModel)
                    result.telemetry = { ...result.telemetry, ...(effort && { effort }), ...(advisorModel && { advisorModel }) };
            }
            const usage = record(message.usage);
            const row = Object.keys(usage).length ? normalizeUsage('claude', usage, `claude:${id}`, nextModel, at) : undefined;
            if (row) {
                row.timestampKnown = timestampKnown;
                if (id)
                    result.requests.push(row);
                else {
                    result.complete = false;
                    result.warnings.push('缺少响应标识的记录仅用于当前上下文');
                }
            }
            if ((!id || !seen.has(id) || claudeContextId === id) && (entry.isSidechain !== true || info.parentId)) {
                claudeContextId = id;
                // Routed providers can return a different model name for the same prompt.
                // The observed prompt remains valid; only its model-specific capacity changes.
                if (model && nextModel !== model) {
                    result.capacity = null;
                    result.buffer = undefined;
                    if (!row?.input) {
                        result.used = null;
                        result.at = at;
                        prompt?.invalidate();
                    }
                }
                model = nextModel;
                // Some providers emit zero placeholders even when message content exists.
                if (row && row.input > 0) {
                    result.used = row.input;
                    result.at = at;
                    result.compacted = false;
                    if (id)
                        prompt?.mark(at, id);
                }
            }
            prompt?.claude(entry, at);
            if (id)
                seen.add(id);
            result.info.cwd = display(entry.cwd, 4096) || result.info.cwd;
        }
        else {
            const payload = record(entry.payload);
            activity?.accept(entry, ownTurn || entry.type === 'turn_context');
            timing?.accept(entry, ownTurn || entry.type === 'turn_context');
            prompt?.codex(entry, at, ownTurn || entry.type === 'turn_context');
            if (entry.type === 'session_meta') {
                // A fork can carry parent history. Only metadata for this session is authoritative.
                if (payload.id && payload.id !== info.id)
                    continue;
                result.info.cwd = display(payload.cwd, 4096) || result.info.cwd;
                if (!model)
                    model = display(payload.model);
            }
            // 首轮可能在 token_count 前取消，此时只记录已上报的容量。
            if (ownTurn && entry.type === 'event_msg' && payload.type === 'task_started' && result.used === null
                && (!payload.thread_id || payload.thread_id === info.id)) {
                result.capacity = tokenNumber(payload.model_context_window) || result.capacity;
            }
            if (entry.type === 'turn_context') {
                if (payload.thread_id && payload.thread_id !== info.id)
                    continue;
                ownTurn = true;
                const nextModel = display(payload.model) || model;
                if (model && nextModel !== model) {
                    result.used = null;
                    result.capacity = null;
                    result.at = at;
                    result.runtime = {};
                    result.categories = {};
                    lastContextId = '';
                    awaitingCodexUsage = true;
                    prompt?.invalidate();
                }
                model = nextModel;
                if (!options.usageOnly) {
                    const effort = display(payload.effort ?? payload.reasoning_effort, 32);
                    if (effort)
                        result.telemetry = { ...result.telemetry, effort };
                }
                const capacity = tokenNumber(payload.model_context_window) || null;
                if (capacity !== null)
                    result.capacity = capacity;
                for (const key of ['model_auto_compact_token_limit', 'model_auto_compact_token_limit_scope'])
                    if (Object.hasOwn(payload, key))
                        result.runtime[key] = payload[key];
            }
            if (entry.type === 'compacted' || (entry.type === 'event_msg' && ['context_compacted', 'compaction_completed'].includes(payload.type))) {
                result.used = null;
                result.at = at;
                result.categories = {};
                result.compacted = true;
                awaitingCodexUsage = true;
                lastContextId = '';
            }
            if (!options.usageOnly && ownTurn && timestampKnown && entry.type === 'event_msg' && payload.type === 'token_count'
                && payload.rate_limits && (!payload.thread_id || payload.thread_id === info.id)) {
                const sample = codexQuota(payload.rate_limits);
                if (sample && at >= (codexLimits.get(sample.id)?.at ?? '') && (codexLimits.has(sample.id) || codexLimits.size < 32))
                    codexLimits.set(sample.id, { at, limits: sample.limits });
            }
            if (entry.type === 'token_usage_record' && (!payload.thread_id || payload.thread_id === info.id)) {
                const id = display(payload.response_id, 200);
                if (!id) {
                    result.complete = false;
                    continue;
                }
                const row = normalizeUsage('codex', { ...record(payload.usage), service_tier: payload.usage?.service_tier ?? payload.service_tier }, `codex:${id}`, display(payload.model) || model || fallbackModel, at);
                row.timestampKnown = timestampKnown;
                result.requests.push(row);
                if (ownTurn && (row.input > 0 || row.output > 0) && (!result.at || at >= result.at)
                    && (!seen.has(id) || (lastContextId === id && !result.compacted))) {
                    if (!model)
                        model = row.model;
                    result.used = row.input + row.output;
                    result.at = at;
                    result.compacted = false;
                    lastContextId = id;
                    awaitingCodexUsage = false;
                    prompt?.mark(at);
                }
                seen.add(id);
                if (payload.thread_token_usage) {
                    const total = normalizeUsage('codex', payload.thread_token_usage, 'cumulative', '', at);
                    modernTotal = mergeCumulative(modernTotal, total);
                }
            }
            if (entry.type === 'event_msg' && payload.type === 'token_count' && payload.info && (!payload.thread_id || payload.thread_id === info.id)) {
                const usage = record(payload.info);
                const last = normalizeUsage('codex', record(usage.last_token_usage), 'last', model || fallbackModel, at);
                const advanced = !legacy || Number(usage.total_token_usage?.input_tokens) > legacy.input || Number(usage.total_token_usage?.output_tokens) > legacy.output;
                const eligible = ownTurn && (!result.at || at >= result.at) && (!awaitingCodexUsage || advanced);
                if (eligible && (last.input > 0 || last.output > 0)) {
                    result.used = last.input + last.output;
                    result.at = at;
                    result.compacted = false;
                    awaitingCodexUsage = false;
                    prompt?.mark(at);
                }
                if (eligible)
                    result.capacity = tokenNumber(usage.model_context_window) || result.capacity;
                if (usage.total_token_usage) {
                    const total = normalizeUsage('codex', usage.total_token_usage, 'cumulative', '', at);
                    if (options.usageOnly && ownTurn && !info.parentId && usage.last_token_usage && (!legacy || advanced)) {
                        const id = `codex:legacy:${info.id}:${total.input}:${total.output}:${total.cacheRead}:${total.reasoning}`;
                        // Only allocate the observed request, never a lifetime counter to its final day.
                        legacyRequests.push({ ...last, id, timestampKnown });
                        if (!legacy && (total.input !== last.input || total.output !== last.output))
                            result.complete = false;
                        if (legacy && (total.input - legacy.input !== last.input || total.output - legacy.output !== last.output))
                            result.complete = false;
                    }
                    if (info.parentId && !legacyBaseline) {
                        // A child's copied prefix is not billed again. Without request IDs this boundary is only an estimate.
                        legacyBaseline = { ...total };
                        for (const key of TOKEN_KEYS)
                            legacyBaseline[key] = Math.max(0, total[key] - (ownTurn ? last[key] : 0));
                    }
                    legacy = total;
                }
            }
        }
    }
    result.info.model = model || fallbackModel || 'unknown';
    result.info.title = customTitle ?? sessionTitle(info.title) ?? aiTitle ?? info.title;
    result.messageBreakdown = prompt?.publish(result.categories);
    if (options.usageOnly && !result.requests.length) {
        result.requests = legacyRequests;
        if (info.parentId && legacy)
            result.complete = false;
    }
    result.requests = mergeRequests(result.requests);
    result.cumulative = modernTotal ?? legacy;
    if (!modernTotal && legacy && legacyBaseline) {
        result.cumulative = { ...legacy, complete: false };
        delete result.cumulative.uncachedInput;
        for (const key of TOKEN_KEYS)
            result.cumulative[key] = Math.max(0, legacy[key] - legacyBaseline[key]);
        result.warnings.push('Legacy child totals use an estimated inherited-history baseline');
    }
    if (result.compacted)
        result.warnings.push('Compacted; waiting for the next valid context measurement');
    result.warnings = [...new Set(result.warnings)];
    // Usage completeness and execution-log completeness are independent measurements.
    result.activity = activity?.finish(true);
    result.timing = timing?.finish();
    result.details = details?.finish();
    if (codexLimits.size)
        result.quota = [...codexLimits.values()].flatMap(sample => sample.limits);
    return result;
}
export async function readSession(file, info, options = {}) {
    let malformed = false;
    async function* entries() {
        const stream = fs.createReadStream(file, { encoding: 'utf8' });
        try {
            for await (const line of readline.createInterface({ input: stream, crlfDelay: Infinity })) {
                if (!line.trim())
                    continue;
                if (line.length > 8_000_000) {
                    malformed = true;
                    continue;
                }
                try {
                    yield JSON.parse(line);
                }
                catch {
                    malformed = true;
                }
            }
        }
        finally {
            stream.destroy();
        }
    }
    const result = await parseEvents(info, entries(), options);
    if (malformed) {
        result.complete = false;
        if (result.activity)
            result.activity.complete = false;
        if (result.timing)
            result.timing.complete = false;
        if (result.details)
            result.details.complete = false;
        result.warnings.push('Incomplete or invalid log lines were skipped');
    }
    return result;
}
//# sourceMappingURL=reader.js.map
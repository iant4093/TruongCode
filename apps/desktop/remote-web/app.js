/* TruongCode Remote — dependency-free companion web app.
 *
 * Plain browser JavaScript, no build step, no frameworks and no external
 * requests. All state comes from the local TruongCode remote HTTP API; the
 * session cookie is HttpOnly and never visible to this script. Every piece of
 * server or transcript text is inserted with textContent / DOM nodes, never
 * unsanitised HTML.
 */
(function () {
  'use strict';

  /* ================================================================ constants */

  var POLL_MS = 700;
  var HIDDEN_POLL_MS = 5000;
  var REQUEST_TIMEOUT_MS = 9000;
  var OFFLINE_AFTER_FAILURES = 3;
  var MAX_ERROR_LEN = 240;
  var STORE_PREFIX = 'truongcode-remote:';
  var DRAFT_PREFIX = STORE_PREFIX + 'draft:';

  /* ================================================================== dom refs */

  function $(id) {
    return document.getElementById(id);
  }

  var bootView = $('bootView');
  var loginView = $('loginView');
  var loginForm = $('loginForm');
  var pinInput = $('pinInput');
  var loginError = $('loginError');
  var loginNotice = $('loginNotice');
  var loginNoticeText = $('loginNoticeText');
  var loginProgress = $('loginProgress');
  var pairBtn = $('pairBtn');
  var loginVersion = $('loginVersion');

  var remoteApp = $('remoteApp');
  var drawerScrim = $('drawerScrim');
  var sidebar = $('sidebar');
  var sidebarBrandBtn = $('sidebarBrandBtn');
  var drawerCloseBtn = $('drawerCloseBtn');
  var newSessionBtn = $('newSessionBtn');
  var homeBtn = $('homeBtn');
  var projectList = $('projectList');
  var sessionList = $('sessionList');
  var sessionListEmpty = $('sessionListEmpty');
  var projectsCount = $('projectsCount');
  var seeAllBtn = $('seeAllBtn');
  var sidebarWorkspace = $('sidebarWorkspace');
  var logoutBtn = $('logoutBtn');
  var sidebarVersion = $('sidebarVersion');
  var drawerError = $('drawerError');

  var mainEl = $('main');
  var mobileBrandBtn = $('mobileBrandBtn');
  var sessionTitle = $('sessionTitle');
  var renameBtn = $('renameBtn');
  var findBtn = $('findBtn');
  var controlBar = $('controlBar');
  var findBar = $('chatFind');
  var findInput = $('chatFindInput');
  var findCount = $('chatFindCount');
  var findPrev = $('chatFindPrev');
  var findNext = $('chatFindNext');
  var findClose = $('chatFindClose');
  var chatFind = null;
  var busyBadge = $('busyBadge');
  var statusPill = $('statusPill');
  var statusText = $('statusText');
  var newSessionIconBtn = $('newSessionIconBtn');
  var menuBtn = $('menuBtn');
  var banners = $('banners');

  var sessionPane = $('sessionPane');
  var modelChip = $('modelChip');
  var modelChipLabel = $('modelChipLabel');
  var variantChip = $('variantChip');
  var variantChipLabel = $('variantChipLabel');
  var modeExplore = $('modeExplore');
  var modeBuild = $('modeBuild');
  var modePlan = $('modePlan');
  var newSessionTopBtn = $('newSessionTopBtn');

  var transcriptScroll = $('transcriptScroll');
  var transcriptEl = $('transcript');
  var jumpLatest = $('jumpLatest');

  var composerForm = $('composer');
  var promptInput = $('promptInput');
  var draftNotice = $('draftNotice');
  var draftStatus = $('draftStatus');
  var draftReview = $('draftReview');
  var draftCopies = $('draftCopies');
  var draftStored = $('draftStored');
  var draftCombine = $('draftCombine');
  var composerWorking = $('composerWorking');
  var composerWorkingText = $('composerWorkingText');
  var composerHint = $('composerHint');
  var sendBtn = $('sendBtn');
  var stopBtn = $('stopBtn');

  var homePane = $('homePane');

  var questionBtn = $('questionBtn');
  var questionOverlay = $('questionOverlay');
  var questionSheet = questionOverlay.querySelector('.question-sheet');
  var questionBody = $('questionBody');
  var questionFields = $('questionFields');
  var questionCloseBtn = $('questionCloseBtn');
  var questionSubmit = $('questionSubmit');
  var questionSkip = $('questionSkip');
  var questionConfirm = $('questionConfirm');
  var questionSkipConfirm = $('questionSkipConfirm');
  var questionBack = $('questionBack');
  var questionError = $('questionError');

  var questionReview = null;
  var questionPress = null;
  var questionAwaitingRefresh = false;

  var permissionOverlay = $('permissionOverlay');
  var permissionDialog = permissionOverlay.querySelector('.permission-dialog');
  var permissionTitle = $('permissionTitle');
  var permissionDesc = $('permissionDesc');
  var defaultPermissionTitle = permissionTitle.textContent;
  var defaultPermissionDesc = permissionDesc.textContent;
  var permissionAction = $('permissionAction');
  var permissionTarget = $('permissionTarget');
  var permissionDescRow = $('permissionDescRow');
  var permissionDetail = $('permissionDetail');
  var permissionQueue = $('permissionQueue');
  var permissionError = $('permissionError');
  var permissionFoot = $('permissionFoot');
  var permAllowBtn = $('permAllowBtn');
  var permAlwaysBtn = $('permAlwaysBtn');
  var permDenyBtn = $('permDenyBtn');
  var permButtons = [permAllowBtn, permAlwaysBtn, permDenyBtn];

  var modelOverlay = $('modelOverlay');
  var modelSheet = modelOverlay.querySelector('.sheet');
  var modelCloseBtn = $('modelCloseBtn');
  var modelSearch = $('modelSearch');
  var modelSearchClear = $('modelSearchClear');
  var modelList = $('modelList');
  var modelEmpty = $('modelEmpty');
  var modelError = $('modelError');

  var variantOverlay = $('variantOverlay');
  var variantSheet = variantOverlay.querySelector('.sheet');
  var variantCloseBtn = $('variantCloseBtn');
  var variantDesc = $('variantDesc');
  var variantList = $('variantList');
  var variantError = $('variantError');

  var renameOverlay = $('renameOverlay');
  var renameDialog = renameOverlay.querySelector('.dialog');
  var renameForm = $('renameForm');
  var renameInput = $('renameInput');
  var renameError = $('renameError');
  var renameCloseBtn = $('renameCloseBtn');
  var renameCancelBtn = $('renameCancelBtn');
  var renameSaveBtn = $('renameSaveBtn');

  var liveRegion = $('liveRegion');
  var toastRegion = $('toastRegion');

  /* ==================================================================== state */

  var state = {
    authenticated: false,
    connection: 'connecting',
    pollFailures: 0,
    refreshQueued: false,
    data: null,
    epoch: 0,
    actionInFlight: null,
    actionError: null,
    view: 'session',
    draftKey: null,
    drafts: {},
    draftRevision: 0,
    draftReview: null,
    draftPress: null,
    suggestionPress: null,
    promptComposing: false,
    homePromptSelection: null,
    sending: null,
    sendPress: null,
    pinnedToBottom: true,
    scrollAdjusting: false,
    jumpFrom: null,
    scrollAdjustTimer: null,
    transcriptSig: null,
    transcriptViewport: null,
    navSig: null,
    homeSig: null,
    homePressEpoch: 0,
    bannerSig: null,
    modelQuery: '',
    modelPendingId: null,
    modelReturnFocus: null,
    modelListSig: null,
    dismissalTap: null,
    variantPendingId: null,
    variantReturnFocus: null,
    variantListSig: null,
    renameReturnFocus: null,
    renameTarget: null,
    renameComposing: false,
    drawerOpen: false,
    drawerReturnFocus: null,
    permission: {
      open: false,
      requestId: null,
      submitting: false,
      awaiting: false,
      chosen: null,
      error: null,
      previousFocus: null,
    },
    health: null,
    versionLabel: '',
  };

  var login = {
    submitting: false,
    lockedUntil: 0,
    lockTimer: null,
    lockBase: '',
  };

  var pollTimer = null;
  var pollInFlight = false;
  var scrollRaf = 0;

  /* ================================================================= utilities */

  function el(tag, cls, text) {
    var node = document.createElement(tag);
    if (cls) node.className = cls;
    if (text !== undefined && text !== null) node.textContent = String(text);
    return node;
  }

  function icon(name, cls) {
    var svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
    svg.setAttribute('class', 'icon' + (cls ? ' ' + cls : ''));
    svg.setAttribute('aria-hidden', 'true');
    svg.setAttribute('focusable', 'false');
    var use = document.createElementNS('http://www.w3.org/2000/svg', 'use');
    use.setAttribute('href', '#i-' + name);
    svg.appendChild(use);
    return svg;
  }

  function str(value, fallback) {
    if (typeof value === 'string') return value;
    if (typeof value === 'number' && isFinite(value)) return String(value);
    if (typeof value === 'boolean') return String(value);
    return fallback === undefined ? '' : fallback;
  }

  function pick(obj) {
    if (!obj || typeof obj !== 'object') return undefined;
    for (var i = 1; i < arguments.length; i++) {
      var v = obj[arguments[i]];
      if (v !== undefined && v !== null) return v;
    }
    return undefined;
  }

  function finiteNumber(value, fallback) {
    var n = typeof value === 'number' ? value : Number(value);
    return typeof n === 'number' && isFinite(n) ? n : fallback;
  }

  function clampInt(value, fallback, min, max) {
    var n = Math.round(finiteNumber(value, fallback));
    if (min !== undefined && n < min) n = min;
    if (max !== undefined && n > max) n = max;
    return n;
  }

  function safeErrorText(raw, fallback) {
    var s = typeof raw === 'string' ? raw : '';
    s = s
      .replace(/<[^>]*>/g, ' ')
      .replace(/[\u0000-\u001f\u007f]+/g, ' ')
      .replace(/\s+/g, ' ')
      .trim();
    if (!s) s = fallback || 'Something went wrong. Please try again.';
    if (s.length > MAX_ERROR_LEN) s = s.slice(0, MAX_ERROR_LEN - 1).trimEnd() + '…';
    return s;
  }

  function oneLine(value, max) {
    var t = str(value).replace(/\s+/g, ' ').trim();
    if (max && t.length > max) t = t.slice(0, max - 1).trimEnd() + '…';
    return t;
  }

  function clipText(value, max) {
    var s = str(value);
    if (s.length <= max) return s;
    return s.slice(0, max).replace(/\s+$/, '') + '\n… (truncated for display)';
  }

  function announce(message) {
    if (!liveRegion) return;
    liveRegion.textContent = '';
    window.setTimeout(function () {
      liveRegion.textContent = str(message);
    }, 30);
  }

  function showToast(text) {
    if (!toastRegion) return;
    var node = el('div', 'toast', text);
    toastRegion.appendChild(node);
    window.setTimeout(function () {
      if (node.parentNode) node.parentNode.removeChild(node);
    }, 1700);
  }

  function baseName(path) {
    var s = str(path).replace(/[\\/]+$/, '');
    if (!s) return '';
    var parts = s.split(/[\\/]/);
    return parts[parts.length - 1] || s;
  }

  function shortenWorkspacePath(path) {
    var s = str(path);
    if (!s) return '';
    var parts = s.split(/[\\/]+/).filter(Boolean);
    if (parts.length <= 2) return s;
    return '\u2026/' + parts.slice(-2).join('/');
  }

  function formatRelative(ms) {
    var t = finiteNumber(ms, 0);
    if (!t) return '';
    var now = Date.now();
    var diff = now - t;
    if (diff < 0) return 'just now';
    var sec = Math.floor(diff / 1000);
    if (sec < 45) return 'just now';
    var min = Math.floor(sec / 60);
    if (min < 60) return min + 'm ago';
    var hr = Math.floor(min / 60);
    if (hr < 24) return hr + 'h ago';
    var days = Math.floor(hr / 24);
    if (days === 1) return 'yesterday';
    if (days < 7) return days + 'd ago';
    var d = new Date(t);
    var sameYear = d.getFullYear() === new Date().getFullYear();
    try {
      return d.toLocaleDateString(undefined, sameYear ? { month: 'short', day: 'numeric' } : { year: 'numeric', month: 'short', day: 'numeric' });
    } catch (_) {
      return days + 'd ago';
    }
  }

  function formatAbsolute(ms) {
    var t = finiteNumber(ms, 0);
    if (!t) return '';
    try {
      return new Date(t).toLocaleString();
    } catch (_) {
      return '';
    }
  }

  function formatTokenCount(value) {
    var n = finiteNumber(value, 0);
    if (n <= 0) return '';
    if (n >= 1000000) return (Math.round(n / 100000) / 10).toFixed(1).replace(/\.0$/, '') + 'M';
    if (n >= 1000) return (Math.round(n / 100) / 10).toFixed(1).replace(/\.0$/, '') + 'k';
    return String(Math.round(n));
  }

  function formatCost(value) {
    var n = finiteNumber(value, 0);
    if (n <= 0) return '';
    if (n >= 1) return '$' + n.toFixed(2);
    if (n >= 0.01) return '$' + n.toFixed(3);
    return '$' + n.toFixed(4);
  }

  function safeHref(rawUrl) {
    var s = str(rawUrl).trim();
    if (!s) return null;
    try {
      var u = new URL(s, window.location.origin);
      if (u.protocol === 'http:' || u.protocol === 'https:') return u.href;
    } catch (_) {
      /* fall through */
    }
    return null;
  }

  function copyText(text) {
    var value = str(text);
    if (!value) return Promise.resolve(false);
    if (navigator.clipboard && window.isSecureContext) {
      return navigator.clipboard.writeText(value).then(
        function () {
          return true;
        },
        function () {
          return legacyCopy(value);
        }
      );
    }
    return Promise.resolve(legacyCopy(value));
  }

  function legacyCopy(value) {
    var ta = null;
    try {
      ta = document.createElement('textarea');
      ta.value = value;
      ta.setAttribute('readonly', '');
      ta.style.position = 'fixed';
      ta.style.top = '-1000px';
      ta.style.left = '0';
      ta.style.opacity = '0';
      document.body.appendChild(ta);
      ta.select();
      ta.setSelectionRange(0, value.length);
      return document.execCommand('copy');
    } catch (_) {
      return false;
    } finally {
      if (ta && ta.parentNode) ta.parentNode.removeChild(ta);
    }
  }

  /* ================================================================== labels */

  var PROVIDER_LABELS = {
    anthropic: 'Anthropic',
    openai: 'OpenAI',
    google: 'Google',
    openrouter: 'OpenRouter',
    meta: 'Meta',
    deepseek: 'DeepSeek',
    xai: 'xAI',
    groq: 'Groq',
    mistral: 'Mistral',
    ollama: 'Ollama',
    custom: 'Custom',
  };

  var MODEL_WORDS = {
    gpt: 'GPT',
    ai: 'AI',
    vl: 'VL',
    oss: 'OSS',
    glm: 'GLM',
    api: 'API',
    url: 'URL',
    mcp: 'MCP',
    deepseek: 'DeepSeek',
    openai: 'OpenAI',
    openrouter: 'OpenRouter',
    xai: 'xAI',
    claude: 'Claude',
    gemini: 'Gemini',
    llama: 'Llama',
    qwen: 'Qwen',
    kimi: 'Kimi',
    grok: 'Grok',
    mistral: 'Mistral',
    muse: 'Muse',
    gemma: 'Gemma',
  };

  var EFFORT_LABELS = {
    default: 'Default',
    low: 'Low',
    medium: 'Medium',
    high: 'High',
    xhigh: 'XHigh',
    max: 'Max',
  };

  var EFFORT_HINTS = {
    default: 'Let the model decide',
    low: 'Quick, light reasoning',
    medium: 'Balanced thinking',
    high: 'Deeper reasoning',
    xhigh: 'Extended reasoning',
    max: 'Most thorough reasoning',
  };

  var ACTION_LABELS = {
    read: 'Read',
    edit: 'Edit',
    write: 'Write',
    glob: 'Find files',
    grep: 'Search',
    list: 'List',
    shell: 'Shell',
    bash: 'Shell',
    webfetch: 'Web fetch',
    subagent: 'Subagent',
    task: 'Subagent',
    todowrite: 'Update todos',
    apply_patch: 'Apply patch',
  };

  var TOOL_LABELS = {
    read: 'Read',
    write: 'Write',
    edit: 'Edit',
    apply_patch: 'Apply patch',
    bash: 'Shell',
    shell: 'Shell',
    glob: 'Find files',
    grep: 'Search',
    list: 'List',
    webfetch: 'Web fetch',
    todowrite: 'Todos',
    task: 'Subagent',
    subagent: 'Subagent',
  };

  var TOOL_ICONS = {
    read: 'file-text',
    write: 'edit',
    edit: 'edit',
    apply_patch: 'edit',
    bash: 'terminal',
    shell: 'terminal',
    glob: 'folder',
    grep: 'search',
    list: 'folder',
    webfetch: 'globe',
    todowrite: 'list-checks',
    task: 'bot',
    subagent: 'bot',
  };

  function providerLabel(id) {
    var key = str(id).toLowerCase();
    if (!key) return 'Other';
    if (typeof PROVIDER_LABELS[key] === 'string') return PROVIDER_LABELS[key];
    return key.charAt(0).toUpperCase() + key.slice(1);
  }

  function providerInitials(id) {
    var label = providerLabel(id).replace(/[^A-Za-z0-9]/g, '');
    return (label.slice(0, 2) || '?').toUpperCase();
  }

  function humanizeModelId(rawId) {
    var s = str(rawId).trim();
    if (!s) return 'Model';
    var slash = s.lastIndexOf('/');
    if (slash >= 0) s = s.slice(slash + 1);
    s = s.replace(/:[A-Za-z0-9._-]+$/, '');
    var parts = s.split(/[-_]+/).filter(Boolean);
    if (!parts.length) return s || 'Model';
    var out = [];
    for (var i = 0; i < parts.length; i++) {
      var tok = parts[i];
      if (/^\d+$/.test(tok) && /^\d+$/.test(parts[i + 1] || '')) {
        var version = tok;
        while (/^\d+$/.test(parts[i + 1] || '')) {
          i += 1;
          version += '.' + parts[i];
        }
        out.push(version);
        continue;
      }
      var lower = tok.toLowerCase();
      if (MODEL_WORDS[lower]) out.push(MODEL_WORDS[lower]);
      else if (/^v\d+(\.\d+)*$/i.test(tok)) out.push('V' + tok.slice(1));
      else if (/^[a-z]\d+[a-z]?$/i.test(tok)) out.push(tok.toUpperCase());
      else out.push(tok.charAt(0).toUpperCase() + tok.slice(1));
    }
    return out.join(' ');
  }

  function modelLabelFromId(id, provider) {
    var s = str(id);
    if (!s) return 'Model';
    var p = str(provider).toLowerCase();
    if (p && s.toLowerCase().indexOf(p + '/') === 0) s = s.slice(p.length + 1);
    return humanizeModelId(s);
  }

  // Match desktop catalog validation. A display label never becomes a
  // route, and incomplete releases fall back to the model id.
  function modelRelease(model) {
    var release = model && model.release;
    function valid(label) {
      return typeof label === 'string' && label.length > 0 && label.length <= 128 &&
        label.trim() === label && /^[\p{Alphabetic}\p{Number} _.+()-]+$/u.test(label) &&
        new TextEncoder().encode(label).length <= 128;
    }
    if (!release || !valid(release.name) || (release.family !== undefined &&
        (!valid(release.family) || release.family.indexOf(' ') >= 0)) ||
        typeof release.released !== 'string' || !/^(?!0000)\d{4}-\d{2}-\d{2}$/.test(release.released)) return null;
    var day = new Date(release.released + 'T00:00:00Z');
    return Number.isFinite(day.getTime()) && day.toISOString().slice(0, 10) === release.released ? release : null;
  }

  function pickerName(model) {
    var release = modelRelease(model);
    return release ? release.name : modelLabelFromId(model.id, model.provider);
  }

  function modeLabel(mode) {
    var m = str(mode).toLowerCase();
    if (m === 'build') return 'Build';
    if (m === 'plan') return 'Plan';
    if (m === 'explore') return 'Explore';
    return m ? m.charAt(0).toUpperCase() + m.slice(1) : 'Build';
  }

  function actionLabel(action) {
    var raw = str(action).trim();
    if (!raw) return 'Action';
    var key = raw.toLowerCase();
    if (ACTION_LABELS[key]) return ACTION_LABELS[key];
    var colon = key.indexOf(':');
    if (colon > 0 && ACTION_LABELS[key.slice(0, colon)]) return ACTION_LABELS[key.slice(0, colon)];
    return key.replace(/[_-]+/g, ' ').replace(/\b\w/g, function (c) {
      return c.toUpperCase();
    });
  }

  function toolDisplayName(name) {
    var raw = str(name).trim() || 'Tool';
    var key = raw.toLowerCase();
    if (TOOL_LABELS[key]) return TOOL_LABELS[key];
    return raw.replace(/[_-]+/g, ' ').replace(/\b\w/g, function (c) {
      return c.toUpperCase();
    });
  }

  function toolIconName(name) {
    var k = str(name).toLowerCase();
    if (TOOL_ICONS[k]) return TOOL_ICONS[k];
    if (k.indexOf('search') >= 0 || k.indexOf('grep') >= 0) return 'search';
    if (k.indexOf('read') >= 0 || k.indexOf('fetch') >= 0 && k.indexOf('web') < 0) return 'file-text';
    if (k.indexOf('web') >= 0) return 'globe';
    if (k.indexOf('edit') >= 0 || k.indexOf('write') >= 0 || k.indexOf('patch') >= 0) return 'edit';
    if (k.indexOf('bash') >= 0 || k.indexOf('shell') >= 0 || k.indexOf('exec') >= 0) return 'terminal';
    if (k.indexOf('todo') >= 0) return 'list-checks';
    if (k.indexOf('agent') >= 0 || k.indexOf('task') >= 0) return 'bot';
    return 'wrench';
  }

  function effortLabel(id) {
    var key = str(id).toLowerCase();
    if (!key || key === 'default') return 'Default';
    if (EFFORT_LABELS[key]) return EFFORT_LABELS[key];
    return key.charAt(0).toUpperCase() + key.slice(1);
  }

  /* ================================================================= markdown */

  var INLINE_RE = /(`+)([^`\n]+?)\1|\*\*([^\n]+?)\*\*|\*([^*\n]+?)\*|\[([^\]\n]+)\]\(([^)\s]+)\)|(https?:\/\/[^\s<>()]+)/g;

  var textSegments = typeof Intl.Segmenter === 'function'
    ? new Intl.Segmenter(undefined, { granularity: 'grapheme' }) : null;

  // WebKit can place a range at the end of a very long wrapped token far
  // beyond the viewport. Bound plain text nodes while rendering, without
  // inserting line breaks, elements or separators into the copyable text.
  function appendPlainText(parent, value) {
    var start = 0;
    function appendTo(end) {
      parent.appendChild(document.createTextNode(value.slice(start, end)));
      start = end;
    }
    if (value.length > 8192) {
      if (!/[^\x00-\x7f]/.test(value)) {
        while (start + 8192 < value.length) appendTo(start + 8192);
      } else if (textSegments) {
        for (var part of textSegments.segment(value)) {
          if (part.index - start < 8192) continue;
          appendTo(part.index);
          if (value.length - start <= 8192) break;
        }
      }
    }
    if (start < value.length) appendTo(value.length);
  }

  function appendInline(parent, text) {
    var src = str(text);
    if (!src) return;
    // A fresh regex per call keeps recursive inline parsing (bold/italic/link
    // labels) isolated from the outer scan.
    var re = new RegExp(INLINE_RE.source, 'g');
    var last = 0;
    var m;
    while ((m = re.exec(src)) !== null) {
      if (m.index > last) appendPlainText(parent, src.slice(last, m.index));
      if (m[1] !== undefined) {
        var code = el('code', '', String(m[2]).replace(/^ (.+) $/, '$1'));
        parent.appendChild(code);
      } else if (m[3] !== undefined) {
        var strong = el('strong');
        appendInline(strong, m[3]);
        parent.appendChild(strong);
      } else if (m[4] !== undefined) {
        if (/^\s|\s$/.test(m[4])) {
          appendPlainText(parent, m[0]);
        } else {
          var em = el('em');
          appendInline(em, m[4]);
          parent.appendChild(em);
        }
      } else if (m[5] !== undefined) {
        appendLink(parent, m[5], m[6]);
      } else if (m[7] !== undefined) {
        var rawUrl = m[7];
        var tail = '';
        while (/[.,;:!?]$/.test(rawUrl)) {
          tail = rawUrl.slice(-1) + tail;
          rawUrl = rawUrl.slice(0, -1);
        }
        while (rawUrl.charAt(rawUrl.length - 1) === ')' && (rawUrl.match(/\(/g) || []).length < (rawUrl.match(/\)/g) || []).length) {
          tail = ')' + tail;
          rawUrl = rawUrl.slice(0, -1);
        }
        var href = safeHref(rawUrl);
        if (href) {
          var a = el('a');
          a.href = href;
          a.target = '_blank';
          a.rel = 'noopener noreferrer';
          appendPlainText(a, rawUrl);
          parent.appendChild(a);
        } else {
          appendPlainText(parent, rawUrl);
        }
        if (tail) appendPlainText(parent, tail);
      }
      last = re.lastIndex;
      if (m[0].length === 0) re.lastIndex += 1;
    }
    if (last < src.length) appendPlainText(parent, src.slice(last));
  }

  function appendLink(parent, label, rawUrl) {
    var href = safeHref(rawUrl);
    if (href) {
      var a = el('a');
      a.href = href;
      a.target = '_blank';
      a.rel = 'noopener noreferrer';
      appendInline(a, label || rawUrl);
      parent.appendChild(a);
    } else {
      appendInline(parent, label || '');
      if (rawUrl) parent.appendChild(document.createTextNode(' (' + str(rawUrl) + ')'));
    }
  }

  function appendInlineLines(parent, lines) {
    for (var i = 0; i < lines.length; i++) {
      if (i > 0) parent.appendChild(document.createElement('br'));
      appendInline(parent, lines[i]);
    }
  }

  function buildCodeBlock(codeText, info, isOpen) {
    var wrap = el('div', 'code-block' + (isOpen ? ' is-streaming' : ''));
    var head = el('div', 'code-head');
    var langRaw = str(info).trim().split(/\s+/)[0] || '';
    var lang = langRaw.replace(/[^A-Za-z0-9_+#.-]/g, '').slice(0, 20);
    head.appendChild(el('span', 'code-lang', lang || 'code'));
    var copyBtn = el('button', 'code-copy');
    copyBtn.type = 'button';
    copyBtn.setAttribute('data-copy-code', '1');
    copyBtn.setAttribute('aria-label', 'Copy code block');
    copyBtn.appendChild(icon('copy'));
    copyBtn.appendChild(el('span', 'code-copy-label', 'Copy'));
    head.appendChild(copyBtn);
    wrap.appendChild(head);
    var pre = el('pre');
    var code = el('code', '', codeText);
    pre.appendChild(code);
    wrap.appendChild(pre);
    return wrap;
  }

  function renderMarkdown(text) {
    var frag = document.createDocumentFragment();
    var src = str(text).replace(/\r\n?/g, '\n');
    var lines = src.split('\n');
    var i = 0;
    var para = [];

    function flushPara() {
      if (!para.length) return;
      var p = el('p');
      appendInlineLines(p, para);
      frag.appendChild(p);
      para = [];
    }

    while (i < lines.length) {
      var line = lines[i];

      // Fenced code blocks (also tolerate an unterminated fence while streaming)
      var fence = line.match(/^\s{0,3}(`{3,}|~{3,})\s*([^`]*)$/);
      if (fence) {
        flushPara();
        var marker = fence[1].charAt(0);
        var markerLen = fence[1].length;
        var info = fence[2] || '';
        var closeRe = new RegExp('^\\s{0,3}' + (marker === '`' ? '`' : '~') + '{' + markerLen + ',}\\s*$');
        var codeLines = [];
        i += 1;
        var closed = false;
        while (i < lines.length) {
          if (closeRe.test(lines[i])) {
            closed = true;
            i += 1;
            break;
          }
          codeLines.push(lines[i]);
          i += 1;
        }
        frag.appendChild(buildCodeBlock(codeLines.join('\n'), info, !closed));
        continue;
      }

      // ATX headings
      var heading = line.match(/^\s{0,3}(#{1,6})\s+(.+?)\s*#*\s*$/);
      if (heading) {
        flushPara();
        var level = heading[1].length;
        var tag = level <= 2 ? 'h3' : level === 3 ? 'h4' : 'h5';
        var h = el(tag);
        appendInline(h, heading[2]);
        frag.appendChild(h);
        i += 1;
        continue;
      }

      // Horizontal rule
      if (/^\s{0,3}([-*_])(?:\s*\1){2,}\s*$/.test(line)) {
        flushPara();
        frag.appendChild(el('hr'));
        i += 1;
        continue;
      }

      // Blockquote (lightweight: one paragraph)
      if (/^\s{0,3}>\s?/.test(line)) {
        flushPara();
        var quoteLines = [];
        while (i < lines.length && /^\s{0,3}>\s?/.test(lines[i])) {
          quoteLines.push(lines[i].replace(/^\s{0,3}>\s?/, ''));
          i += 1;
        }
        var bq = el('blockquote');
        appendInlineLines(bq, quoteLines);
        frag.appendChild(bq);
        continue;
      }

      // Lists
      var itemMatch = line.match(/^\s{0,3}([-*+]|\d{1,3}[.)])\s+(.*)$/);
      if (itemMatch) {
        flushPara();
        var ordered = /\d/.test(itemMatch[1]);
        var list = el(ordered ? 'ol' : 'ul');
        if (ordered) {
          var startNum = parseInt(itemMatch[1], 10);
          if (isFinite(startNum) && startNum !== 1) list.setAttribute('start', String(startNum));
        }
        while (i < lines.length) {
          var im = lines[i].match(/^\s{0,3}([-*+]|\d{1,3}[.)])\s+(.*)$/);
          if (!im || /\d/.test(im[1]) !== ordered) break;
          var itemLines = [im[2]];
          i += 1;
          while (
            i < lines.length &&
            !/^\s*$/.test(lines[i]) &&
            !/^\s{0,3}([-*+]|\d{1,3}[.)])\s+/.test(lines[i]) &&
            !/^\s{0,3}(`{3,}|~{3,})/.test(lines[i]) &&
            !/^\s{0,3}#{1,6}\s+/.test(lines[i]) &&
            !/^\s{0,3}>\s?/.test(lines[i])
          ) {
            itemLines.push(lines[i].replace(/^\s{1,6}/, ''));
            i += 1;
          }
          var li = el('li');
          appendInlineLines(li, itemLines);
          list.appendChild(li);
        }
        frag.appendChild(list);
        continue;
      }

      // Blank line ends a paragraph
      if (/^\s*$/.test(line)) {
        flushPara();
        i += 1;
        continue;
      }

      para.push(line);
      i += 1;
    }

    flushPara();
    return frag;
  }

  /* =============================================================== API client */

  function ApiError(kind, message, status, data, retryAfterSeconds) {
    this.name = 'ApiError';
    this.kind = kind;
    this.message = message;
    this.status = status || 0;
    this.data = data || null;
    this.retryAfterSeconds = retryAfterSeconds;
  }
  ApiError.prototype = Object.create(Error.prototype);
  ApiError.prototype.constructor = ApiError;

  function defaultHttpMessage(status) {
    if (status === 401) return 'Your session has ended. Pair again to reconnect.';
    if (status === 403) return 'The server refused that request.';
    if (status === 404) return 'That item could not be found on the server.';
    if (status === 409) return 'The server is busy right now. Try again in a moment.';
    if (status === 413) return 'That request is too large for the server.';
    if (status === 429) return 'Too many attempts.';
    if (status >= 500) return 'The TruongCode server hit an unexpected error.';
    return 'The server rejected that request (HTTP ' + status + ').';
  }

  function request(path, opts) {
    opts = opts || {};
    var method = opts.method || 'GET';
    var controller = new AbortController();
    var timedOut = false;
    var timer = window.setTimeout(function () {
      timedOut = true;
      try {
        controller.abort();
      } catch (_) {}
    }, opts.timeoutMs || REQUEST_TIMEOUT_MS);
    var headers = { Accept: 'application/json' };
    var init = {
      method: method,
      credentials: 'same-origin',
      cache: 'no-store',
      headers: headers,
      signal: controller.signal,
    };
    if (method !== 'GET') {
      headers['Content-Type'] = 'application/json';
      headers['X-TC-Remote'] = '1';
      init.body = JSON.stringify(opts.body === undefined ? {} : opts.body);
    }
    return fetch(path, init)
      .then(
        function (res) {
          window.clearTimeout(timer);
          var ct = (res.headers.get('content-type') || '').toLowerCase();
          var parse = ct.indexOf('application/json') >= 0 || ct.indexOf('+json') >= 0 ? res.json() : res.text().then(function (t) {
            if (!t) return null;
            try {
              return JSON.parse(t);
            } catch (_) {
              return null;
            }
          });
          return parse
            .catch(function () {
              return null;
            })
            .then(function (data) {
              if (res.ok) return data;
              var raw = data && typeof data === 'object' ? (data.error !== undefined ? data.error : data.message) : null;
              var retry = null;
              if (data && typeof data === 'object' && data.retryAfterSeconds != null) {
                retry = finiteNumber(data.retryAfterSeconds, null);
              }
              if (retry === null) {
                var headerRetry = res.headers.get('retry-after');
                if (headerRetry != null) retry = finiteNumber(headerRetry, null);
              }
              var kind = res.status === 401 ? 'unauthorized' : 'http';
              throw new ApiError(kind, safeErrorText(raw, defaultHttpMessage(res.status)), res.status, data, retry);
            });
        },
        function (err) {
          window.clearTimeout(timer);
          if (err && err.name === 'AbortError') {
            throw new ApiError('timeout', timedOut ? 'The server took too long to respond.' : 'The request was cancelled.', 0);
          }
          throw new ApiError('network', "Couldn't reach the TruongCode server.", 0);
        }
      )
      .catch(function (err) {
        window.clearTimeout(timer);
        if (err instanceof ApiError) throw err;
        throw new ApiError('network', "Couldn't reach the TruongCode server.", 0);
      });
  }

  function isStatePayload(data) {
    return !!(data && typeof data === 'object' && data.snapshot && typeof data.snapshot === 'object' && !Array.isArray(data.snapshot));
  }

  function pickField(obj, camel, snake) {
    if (!obj || typeof obj !== 'object') return undefined;
    return obj[camel] !== undefined ? obj[camel] : obj[snake];
  }

  function normalizeSession(s) {
    if (!s || typeof s !== 'object') return null;
    return {
      id: s.id,
      parentId: pickField(s, 'parentId', 'parent_id') != null && pickField(s, 'parentId', 'parent_id') !== '' ? String(pickField(s, 'parentId', 'parent_id')) : null,
      title: s.title != null ? String(s.title) : '',
      mode: s.mode != null ? String(s.mode) : 'build',
      modelId: s.modelId !== undefined ? s.modelId : (s.model_id != null ? s.model_id : ''),
      workspacePath: s.workspacePath !== undefined ? s.workspacePath : (s.workspace_path != null ? s.workspace_path : ''),
      createdAt: Number(s.createdAt !== undefined ? s.createdAt : (s.created_at != null ? s.created_at : 0)) || 0,
      updatedAt: Number(s.updatedAt !== undefined ? s.updatedAt : (s.updated_at != null ? s.updated_at : 0)) || 0,
    };
  }

  // Match the host's ordinary-question contract. In particular, reject
  // extra fields (including MCP forms) instead of rendering a partial form.
  function hasOnlyFields(value, keys) {
    return !!value && typeof value === 'object' && !Array.isArray(value) &&
      Object.keys(value).every(function (key) { return keys.indexOf(key) !== -1; });
  }

  function questionText(value, limit, multiline) {
    if (typeof value !== 'string' || !value || value.length > 2 * limit ||
        value.trim() !== value || Array.from(value).length > limit) return false;
    return (multiline || !/[\t\n]/.test(value)) && validQuestionControls(value);
  }

  function validQuestionControls(value) {
    // Keep ZWNJ and ZWJ for Persian, Indic and joined emoji.
    return !/[\x00-\x08\x0b-\x1f\x7f-\x9f\xad\u034f\u061c\u180e\u200b\u200e\u200f\u2028-\u202e\u2060-\u206f\ud800-\udfff\ufeff\ufff9-\ufffb\u{e0001}\u{e0020}-\u{e007f}]/u.test(value);
  }

  function ordinaryQuestion(prompt) {
    if (!hasOnlyFields(prompt, ['question', 'header', 'options', 'multiple', 'custom']) ||
        !questionText(prompt.question, 500, true) ||
        (prompt.header !== undefined && !questionText(prompt.header, 30)) ||
        (prompt.multiple !== undefined && typeof prompt.multiple !== 'boolean') ||
        (prompt.custom !== undefined && typeof prompt.custom !== 'boolean') ||
        !Array.isArray(prompt.options) || prompt.options.length > 8 ||
        (!prompt.options.length && prompt.custom === false)) return false;
    var labels = [];
    return prompt.options.every(function (choice) {
      if (!hasOnlyFields(choice, ['label', 'description']) || !questionText(choice.label, 80) ||
          labels.indexOf(choice.label) !== -1 ||
          (choice.description !== undefined && !questionText(choice.description, 200))) return false;
      labels.push(choice.label);
      return true;
    });
  }

  function visibleQuestion(raw, snap) {
    var request = raw && raw.pendingQuestion;
    if (!request || !Array.isArray(raw.pendingPermissions) || raw.pendingPermissions.length ||
        !hasOnlyFields(request, ['id', 'session_id', 'created_at', 'questions'])) return null;
    var source = raw.snapshot;
    var target = actionTarget(snap);
    var uuid = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
    var active = reviewField(source, 'runningSessionIds', 'running_session_ids');
    var session = source.session;
    if (!target || source.busy !== true || !session || typeof session.id !== 'string' ||
        !uuid.test(session.id) || session.id !== request.session_id ||
        typeof request.id !== 'string' || !uuid.test(request.id) ||
        !Number.isSafeInteger(request.created_at) || request.created_at <= 0 ||
        !Number.isSafeInteger(snap.pickerCreatedAt) || snap.pickerCreatedAt <= 0 ||
        reviewField(session, 'createdAt', 'created_at') !== snap.pickerCreatedAt ||
        reviewField(session, 'parentId', 'parent_id') !== null || session.mode !== source.mode ||
        ['build', 'plan', 'explore'].indexOf(source.mode) === -1 ||
        typeof source.agent !== 'string' || !source.agent.trim() ||
        reviewField(source, 'workspacePath', 'workspace_path') !== target.chat.workspace ||
        reviewField(source, 'modelId', 'model_id') !== target.chat.model ||
        !uuid.test(target.turn) || reviewField(source, 'activeTurnId', 'active_turn_id') !== target.turn ||
        reviewField(source, 'runningSessionId', 'running_session_id') !== session.id ||
        !Array.isArray(active) || active.indexOf(session.id) === -1 ||
        !Array.isArray(request.questions) || !request.questions.length || request.questions.length > 8 ||
        !request.questions.every(ordinaryQuestion)) return null;
    // Preserve selection and draft controls across harmless metadata polls.
    return {
      target: target,
      request: request,
      owner: JSON.stringify([target, snap.pickerCreatedAt, request.id, request.created_at,
        request.questions.map(function (prompt) {
          return [prompt.header, prompt.question, !!prompt.multiple, prompt.custom !== false,
            prompt.options.map(function (option) { return [option.label, option.description]; })];
        })]),
    };
  }

  function buildState(raw) {
    var snapRaw = raw && raw.snapshot && typeof raw.snapshot === 'object' ? raw.snapshot : {};
    var homeRaw = raw && raw.home && typeof raw.home === 'object' ? raw.home : {};
    var snapshot = Object.assign({}, snapRaw);
    snapshot.session = snapRaw.session && typeof snapRaw.session === 'object' ? normalizeSession(snapRaw.session) : null;
    snapshot.sessions = Array.isArray(snapRaw.sessions) ? snapRaw.sessions.map(normalizeSession).filter(Boolean) : [];
    snapshot.messages = Array.isArray(snapRaw.messages) ? snapRaw.messages : [];
    snapshot.models = Array.isArray(snapRaw.models) ? snapRaw.models : [];
    var rawVariants = pickField(snapRaw, 'reasoningVariants', 'reasoning_variants');
    snapshot.reasoningVariants = Array.isArray(rawVariants) ? rawVariants.filter(function (v) {
      return v && typeof v === 'object' && v.id != null;
    }) : [];
    snapshot.warnings = Array.isArray(snapRaw.warnings) ? snapRaw.warnings.filter(function (w) {
      return typeof w === 'string' && w.trim().length > 0;
    }) : [];
    snapshot.busy = !!snapRaw.busy;
    snapshot.activeTurnId = pickField(snapRaw, 'activeTurnId', 'active_turn_id');
    snapshot.mode = str(snapRaw.mode, 'build');
    // Preserve the exact host stamp. Display-only normalization coerces
    // missing or malformed dates to zero, which cannot identify a chat.
    snapshot.picker = pickerReceipt(snapRaw.picker);
    snapshot.pickerCreatedAt = pickField(snapRaw.session, 'createdAt', 'created_at');
    if (snapshot.session && snapRaw.session.mode == null) snapshot.session.mode = snapshot.mode;
    snapshot.modelId = str(pickField(snapRaw, 'modelId', 'model_id'));
    snapshot.workspacePath = str(pickField(snapRaw, 'workspacePath', 'workspace_path'));
    var rawEffort = pickField(snapRaw, 'reasoningEffort', 'reasoning_effort');
    snapshot.reasoningEffort = rawEffort == null ? null : String(rawEffort);
    snapshot.modelFallback = modelFallback(snapRaw, snapshot);
    snapshot.transcriptOwner = transcriptOwner(snapRaw, snapshot);
    var running = reviewField(snapRaw, 'runningSessionIds', 'running_session_ids');
    snapshot.liveToolBatch = !!snapshot.transcriptOwner && snapRaw.busy === true &&
      reviewField(snapRaw, 'runningSessionId', 'running_session_id') === snapshot.session.id &&
      Array.isArray(running) && running.indexOf(snapshot.session.id) !== -1;
    var home = Object.assign({}, homeRaw);
    home.workspacePath = str(pickField(homeRaw, 'workspacePath', 'workspace_path'), snapshot.workspacePath);
    home.projects = Array.isArray(homeRaw.projects) ? homeRaw.projects.filter(function (p) {
      return p && typeof p === 'object';
    }) : [];
    home.sessions = Array.isArray(homeRaw.sessions) ? homeRaw.sessions.filter(function (s) {
      return s && typeof s === 'object';
    }) : [];
    var pending = Array.isArray(raw && raw.pendingPermissions) ? raw.pendingPermissions.filter(function (p) {
      return p && typeof p === 'object' && p.id != null;
    }) : [];
    return { snapshot: snapshot, home: home, pendingPermissions: pending, question: visibleQuestion(raw, snapshot) };
  }

  /* ============================================================== state views */

  function snapshot() {
    return state.data && state.data.snapshot ? state.data.snapshot : null;
  }

  function homeData() {
    return state.data && state.data.home ? state.data.home : null;
  }

  function pendingPermissions() {
    return state.data && Array.isArray(state.data.pendingPermissions) ? state.data.pendingPermissions : [];
  }

  function canMutate() {
    return !!(state.authenticated && state.data && state.connection === 'live' && state.actionInFlight === null);
  }

  function connectionIssueMessage() {
    if (state.connection === 'live') return '';
    if (state.connection === 'offline') return "You're offline. Reconnect, then try again.";
    if (state.connection === 'reconnecting') return 'Connection lost — reconnecting. Try again in a moment.';
    return 'Still connecting to TruongCode. Try again in a moment.';
  }

  function currentModel() {
    var snap = snapshot();
    if (!snap || !snap.modelId) return null;
    var models = snap.models || [];
    for (var i = 0; i < models.length; i++) {
      if (models[i] && models[i].id === snap.modelId) return models[i];
    }
    return { id: snap.modelId, provider: '', reasoningVariants: snap.reasoningVariants || [] };
  }

  function effortOptions(snap) {
    var raw = snap && Array.isArray(snap.reasoningVariants) ? snap.reasoningVariants : [];
    var options = [{ id: 'default', label: 'Default', hint: EFFORT_HINTS.default }];
    var seen = { default: true };
    for (var i = 0; i < raw.length; i++) {
      var v = raw[i];
      if (!v || v.id == null) continue;
      var id = String(v.id);
      var key = id.toLowerCase();
      if (seen[key]) continue;
      seen[key] = true;
      options.push({ id: id, label: str(v.label).trim() || effortLabel(id), hint: EFFORT_HINTS[key] || '' });
    }
    return options;
  }

  function currentEffortId(snap) {
    var effort = snap ? snap.reasoningEffort : null;
    if (!effort || String(effort).toLowerCase() === 'default') return 'default';
    return String(effort);
  }

  function currentEffortLabel(snap) {
    var current = currentEffortId(snap);
    if (current === 'default') return 'Default';
    var options = effortOptions(snap);
    for (var i = 0; i < options.length; i++) {
      if (String(options[i].id).toLowerCase() === current.toLowerCase()) return options[i].label;
    }
    return effortLabel(current);
  }

  function messagesForActive(snap) {
    snap = snap || snapshot();
    if (!snap) return [];
    var list = Array.isArray(snap.messages) ? snap.messages : [];
    var sid = snap.session && snap.session.id != null ? String(snap.session.id) : '';
    var tagged = false;
    for (var i = 0; i < list.length; i++) {
      var m = list[i];
      if (m && (m.sessionId !== undefined || m.session_id !== undefined)) {
        tagged = true;
        break;
      }
    }
    if (!tagged) return sid ? list : [];
    if (!sid) return [];
    return list.filter(function (m) {
      return m && reviewField(m, 'sessionId', 'session_id') === sid;
    });
  }

  function deriveNavigation() {
    var snap = snapshot();
    var h = homeData();
    var workspacePath = snap ? str(snap.workspacePath) : h ? str(h.workspacePath) : '';
    var currentSessionId = snap && snap.session && snap.session.id != null ? String(snap.session.id) : null;
    var rawProjects = h && Array.isArray(h.projects) ? h.projects : [];
    var projects = [];
    rawProjects.forEach(function (p) {
      if (!p || (!p.path && !p.name)) return;
      var path = str(p.path);
      projects.push({
        path: path,
        name: str(p.name).trim() || baseName(path) || 'Workspace',
        sessionCount: clampInt(pickField(p, 'sessionCount', 'session_count'), 0, 0, 100000),
        updatedAt: finiteNumber(pickField(p, 'updatedAt', 'updated_at'), 0),
      });
    });
    if (!projects.length && workspacePath) {
      projects.push({
        path: workspacePath,
        name: baseName(workspacePath) || 'Workspace',
        sessionCount: snap && Array.isArray(snap.sessions) ? snap.sessions.length : 0,
        updatedAt: 0,
      });
    }
    var nameByPath = {};
    projects.forEach(function (p) {
      if (p.path) nameByPath[p.path] = p.name;
    });
    var rawSessions = h && Array.isArray(h.sessions) ? h.sessions : [];
    if (!rawSessions.length && snap && Array.isArray(snap.sessions)) {
      rawSessions = snap.sessions.map(function (s) {
        return Object.assign({ workspacePath: workspacePath }, s);
      });
    }
    var sessions = [];
    rawSessions.forEach(function (s) {
      if (!s || s.id == null) return;
      var wsPath = str(pickField(s, 'workspacePath', 'workspace_path')) || workspacePath;
      var sParent = pickField(s, 'parentId', 'parent_id');
      sessions.push({
        id: String(s.id),
        parentId: sParent != null && sParent !== '' ? String(sParent) : null,
        title: str(s.title).trim() || 'Untitled session',
        mode: str(s.mode, 'build'),
        workspacePath: wsPath,
        updatedAt: finiteNumber(pickField(s, 'updatedAt', 'updated_at'), 0),
        projectName: nameByPath[wsPath] || baseName(wsPath) || 'Workspace',
      });
    });
    sessions.sort(function (a, b) {
      return b.updatedAt - a.updatedAt;
    });
    return {
      projects: projects,
      sessions: sessions,
      workspacePath: workspacePath,
      currentSessionId: currentSessionId,
      nameByPath: nameByPath,
    };
  }

  /* ================================================================== drafts */

  // A draft belongs to a project and, when present, a primary chat. An
  // unscoped key from an older page cannot safely be assigned to a project.
  function draftKeyFor(snap) {
    if (!snap || !snap.workspacePath) return null;
    var session = snap.session;
    if (session && (session.parentId || !session.id ||
        (session.workspacePath && session.workspacePath !== snap.workspacePath))) return null;
    return 'v2:' + JSON.stringify([snap.workspacePath, session ? String(session.id) : null]);
  }

  // Each tab edits against the exact text it last loaded or verified. A failed
  // write stays local to its owner, including while another chat is selected.
  function readDraft(key) {
    try {
      return window.localStorage.getItem(DRAFT_PREFIX + key) || '';
    } catch (_) {
      return undefined;
    }
  }

  function compareDraft(draft, saved) {
    if (saved === undefined) draft.issue = 'storage';
    else if (saved === draft.text) {
      draft.base = saved;
      draft.dirty = false;
      draft.issue = '';
    } else if (saved !== draft.base) draft.issue = 'changed';
    else draft.issue = 'storage';
    // Another tab can replace a verified edit while it is still in the
    // foreground. Keep the copy we offered to review with this exact chat.
    // A clear or a confirmed save ends that review, even on a later visit.
    if (saved !== undefined && !draft.dirty) {
      draft.conflict = draft.issue === 'changed' && draft.text && saved &&
        draft === state.drafts[state.draftKey] ? { createdAt: snapshot().pickerCreatedAt } : null;
    }
  }

  function replacedConflict(key, snap) {
    var draft = key && state.drafts[key];
    return draft && !draft.dirty && draft.conflict && draft.conflict.createdAt !== snap.pickerCreatedAt;
  }

  function loadDraft(key) {
    if (!key) return '';
    var draft = state.drafts[key];
    var saved = readDraft(key);
    if (!draft || replacedConflict(key, snapshot()) ||
        (!draft.dirty && saved !== undefined && (!draft.conflict || !saved))) {
      draft = state.drafts[key] = { text: saved || '', base: saved, dirty: false };
    }
    compareDraft(draft, saved);
    return draft.text;
  }

  function writeDraft(key, draft, value, expected) {
    var saved = readDraft(key);
    if (saved === undefined || (saved !== expected && saved !== value)) {
      compareDraft(draft, saved);
      return false;
    }
    if (saved !== value) {
      try {
        if (value) window.localStorage.setItem(DRAFT_PREFIX + key, value);
        else window.localStorage.removeItem(DRAFT_PREFIX + key);
      } catch (_) {
        draft.issue = 'storage';
        return false;
      }
      saved = readDraft(key);
      if (saved !== value) {
        compareDraft(draft, saved);
        return false;
      }
    }
    draft.text = value;
    compareDraft(draft, saved);
    return true;
  }

  function clearDraft(key, expected) {
    // A receipt only consumes the exact submitted text. Keep the editor
    // empty and offer any newer saved text for deliberate review.
    var draft = state.drafts[key] = { text: '', base: expected, dirty: true };
    if (!writeDraft(key, draft, '', expected) && draft.issue === 'changed') {
      draft.dirty = false;
      draft.base = '';
    }
  }

  function transferDraft(source, key, value) {
    if (!key || !value || (state.drafts[key] && state.drafts[key].dirty)) return;
    var draft = state.drafts[key] = { text: value, base: '', dirty: true };
    // Preserve the blank-chat copy until the new chat has a verified copy.
    if (writeDraft(key, draft, value, '')) clearDraft(source, value);
  }

  function recordDraftEdit() {
    cancelSendPress();
    closeDraftReview();
    state.draftRevision += 1;
    var draft = state.drafts[state.draftKey];
    if (!draft) return;
    draft.text = promptInput.value;
    draft.dirty = true;
    writeDraft(state.draftKey, draft, draft.text, draft.base || '');
  }

  function closeDraftReview() {
    if (state.draftPress) state.draftPress = { cancelled: true };
    if (!state.draftReview) return;
    state.draftReview = null;
    draftCopies.hidden = true;
    draftStored.textContent = '';
    draftReview.setAttribute('aria-expanded', 'false');
    draftReview.textContent = 'Review';
  }

  function renderDraftNotice() {
    updateSuggestions();
    var draft = state.drafts[state.draftKey];
    var review = state.draftReview;
    var press = state.draftPress;
    if (press && !press.cancelled && (press.draft !== draft || press.owner !== sendPressOwner() ||
        state.sending || state.view !== 'session')) state.draftPress = { cancelled: true };
    if (review && (!draft || !draft.issue || review.draft !== draft || review.owner !== sendPressOwner() ||
        state.sending || state.view !== 'session' || overlayContainer())) {
      closeDraftReview();
      review = null;
    }
    draftNotice.hidden = !draft || !draft.issue;
    if (draftNotice.hidden) return;
    var warning = draft.issue === 'changed' ? 'Draft changed elsewhere. Edits stay in this tab.'
      : draft.base === undefined ? 'Can’t read saved drafts. Keep this tab open.'
      : !draft.text ? 'Couldn’t clear the saved draft.'
      : 'Draft not saved. Keep this tab open.';
    if (draftStatus.textContent !== warning) draftStatus.textContent = warning;
    var action = review ? 'Hide' : draft.issue === 'changed' ? 'Review' : 'Retry';
    if (draftReview.textContent !== action) draftReview.textContent = action;
    draftReview.disabled = draftCombine.disabled = !!state.sending;
  }

  function checkStoredDraft() {
    var draft = state.drafts[state.draftKey];
    if (!draft) return;
    var saved = readDraft(state.draftKey);
    var reviewing = draftCopies.contains(document.activeElement);
    if (state.draftReview && state.draftReview.saved !== saved) closeDraftReview();
    if (saved !== draft.base) cancelSendPress();
    compareDraft(draft, saved);
    renderDraftNotice();
    if (reviewing && !state.draftReview && !overlayContainer() && state.view === 'session') {
      if (draft.issue) draftReview.focus();
      else focusComposer();
    }
  }

  function reviewDraft(key, draft, event) {
    if (state.draftReview) {
      closeDraftReview();
    } else if (draft.issue === 'storage') {
      if (draft.dirty) writeDraft(key, draft, draft.text, draft.base || '');
      else if (draft.base === undefined) setComposerValue(loadDraft(key), { silent: true });
      else compareDraft(draft, readDraft(key));
    } else {
      var saved = readDraft(key);
      compareDraft(draft, saved);
      if (draft.issue === 'changed') {
        state.draftReview = {
          draft: draft, local: draft.text, saved: saved, owner: sendPressOwner(), byPointer: event.detail > 0,
        };
        draftStored.textContent = saved || 'No saved text.';
        $('draftOrder').hidden = !saved || !draft.text;
        draftCombine.textContent = !saved ? 'Save again' : !draft.text ? 'Load saved' : 'Combine drafts';
        draftCopies.hidden = false;
        draftReview.setAttribute('aria-expanded', 'true');
        draftStored.focus();
      }
    }
    renderDraftNotice();
    if (draftNotice.hidden) focusComposer();
  }

  function combineDraft(key, draft) {
    var review = state.draftReview;
    if (!review || review.draft !== draft || review.owner !== sendPressOwner() || review.local !== draft.text) return;
    closeDraftReview();
    var value = [review.saved, review.local].filter(Boolean).join('\n\n');
    if (writeDraft(key, draft, value, review.saved)) {
      state.draftRevision += 1;
      setComposerValue(value, { silent: true });
    }
    renderDraftNotice();
    if (draft.issue) draftReview.focus();
    else focusComposer();
  }

  function bindDraftControl(button, activate) {
    function remember() {
      state.draftPress = { button: button, draft: state.drafts[state.draftKey], owner: sendPressOwner() };
    }
    button.addEventListener('pointerdown', remember);
    button.addEventListener('pointercancel', function () { state.draftPress = { cancelled: true }; });
    button.addEventListener('keydown', function (event) {
      if (event.key !== 'Enter' && event.key !== ' ') return;
      if (event.repeat || event.isComposing || event.keyCode === 229) event.preventDefault();
      else remember();
    });
    button.addEventListener('click', function (event) {
      var key = state.draftKey;
      var draft = state.drafts[key];
      var press = state.draftPress;
      state.draftPress = null;
      if (press && (press.button !== button || press.draft !== draft || press.owner !== sendPressOwner())) return;
      if (!draft || !draft.issue || draft.text !== promptInput.value || !state.authenticated || state.sending ||
          overlayContainer() || state.view !== 'session' || key !== draftKeyFor(snapshot())) return;
      // Opening a review can move Combine under the original tap. A
      // keyboard-opened review has no such pointer gesture to consume.
      if (button === draftCombine && state.draftReview && state.draftReview.byPointer && event.detail > 1) return;
      cancelSendPress();
      activate(key, draft, event);
    });
  }

  function clearAllDrafts() {
    cancelSendPress();
    state.drafts = {};
    closeDraftReview();
    draftNotice.hidden = true;
    try {
      var keys = [];
      for (var i = 0; i < window.localStorage.length; i++) {
        var k = window.localStorage.key(i);
        if (k && k.indexOf(DRAFT_PREFIX) === 0) keys.push(k);
      }
      keys.forEach(function (k) {
        window.localStorage.removeItem(k);
      });
    } catch (_) {}
  }

  /* ============================================================ status & chrome */

  var CONNECTION_LABELS = {
    connecting: 'Connecting…',
    live: 'Live',
    reconnecting: 'Reconnecting…',
    offline: 'Offline',
  };

  function updateStatusPill() {
    var conn = state.connection;
    var label = CONNECTION_LABELS[conn] || 'Connecting…';
    statusText.textContent = label;
    statusPill.classList.remove('is-connecting', 'is-live', 'is-reconnecting', 'is-offline');
    statusPill.classList.add('is-' + (CONNECTION_LABELS[conn] ? conn : 'connecting'));
    statusPill.setAttribute('aria-label', 'Connection: ' + label);
    statusPill.title = 'Connection: ' + label;
  }

  function setConnection(next) {
    state.connection = next;
    updateStatusPill();
    renderBanners();
    updateHeader();
    updateComposer();
  }

  function updateVersionLabels() {
    var version = state.health && typeof state.health.version === 'string' ? state.health.version.trim().slice(0, 24) : '';
    if (version) {
      loginVersion.textContent = 'TruongCode Remote · Server v' + version;
      loginVersion.hidden = false;
      sidebarVersion.textContent = 'v' + version;
      state.versionLabel = 'v' + version;
    } else {
      loginVersion.hidden = true;
      loginVersion.textContent = '';
      sidebarVersion.textContent = '';
      state.versionLabel = '';
    }
  }

  function focusComposer() {
    if (state.view !== 'session') return;
    if (!permissionOverlay.hidden) return;
    try {
      promptInput.focus({ preventScroll: true });
    } catch (_) {}
  }

  function focusTranscript() {
    try {
      transcriptScroll.focus({ preventScroll: true });
    } catch (_) {}
  }

  function focusPinInput() {
    try {
      pinInput.focus({ preventScroll: true });
    } catch (_) {}
  }

  /* =========================================================== header updates */

  function updateHeader() {
    var snap = snapshot();
    var isHome = state.view === 'home';
    var hasSession = !!(snap && snap.session);
    var title = 'Loading…';
    if (snap) {
      if (isHome) title = 'Home';
      else if (snap.session) title = str(snap.session.title).trim() || 'Untitled session';
      else title = 'New session';
    }
    if (sessionTitle.textContent !== title) sessionTitle.textContent = title;
    sessionTitle.classList.toggle('is-home-title', isHome);
    renameBtn.hidden = isHome || !hasSession;
    findBtn.hidden = !viewportOwner() || !messagesForActive().length;
    if (chatFind && (findBtn.hidden || chatFind.owner !== viewportOwner())) closeChatFind(false);
    renameBtn.disabled = !renameTarget(snap) || !canMutate();
    busyBadge.hidden = !(snap && snap.busy);

    var model = currentModel();
    var modelText = model && model.id ? pickerName(model) : 'Model';
    if (modelChipLabel.textContent !== modelText) modelChipLabel.textContent = modelText;
    var route = activePickerRoute(snap);
    modelChip.disabled = !route || state.actionInFlight !== null;
    var fallback = !!(snap && snap.modelFallback);
    $('modelFallbackChip').hidden = !fallback;
    var notice = fallback ? 'Saved model unavailable. ' : '';
    modelChip.setAttribute('aria-label', notice + 'Choose model' + (snap && model && model.id ? ': ' + modelText : ''));
    modelChip.title = notice + (model && model.id ? 'Model: ' + modelText + (modelText === model.id ? '' : ' · ' + model.id) : 'Choose model');

    var variants = snap && Array.isArray(snap.reasoningVariants) ? snap.reasoningVariants : [];
    var showVariant = variants.length > 1;
    variantChip.hidden = !showVariant;
    if (showVariant) {
      var effortText = currentEffortLabel(snap);
      if (variantChipLabel.textContent !== effortText) variantChipLabel.textContent = effortText;
      variantChip.setAttribute('aria-label', 'Reasoning effort: ' + effortText);
      variantChip.title = 'Reasoning effort: ' + effortText;
    }
    variantChip.disabled = !showVariant || !pickerVariants(snap, route) || state.actionInFlight !== null;

    var mode = snap ? str(snap.mode, 'build') : '';
    modeExplore.hidden = mode !== 'explore';
    modeBuild.setAttribute('aria-pressed', mode === 'build' ? 'true' : 'false');
    modePlan.setAttribute('aria-pressed', mode === 'plan' ? 'true' : 'false');
    var mutate = canMutate();
    modeExplore.disabled = true;
    var control = actionTarget(snap);
    modeBuild.disabled = !mutate || !control || control.turn !== null;
    modePlan.disabled = !mutate || !control;

    var canCreate = mutate && !!control && !pendingPermissions().length;
    newSessionBtn.disabled = !canCreate;
    newSessionTopBtn.disabled = !canCreate;
    newSessionIconBtn.disabled = !canCreate;
    logoutBtn.disabled = state.actionInFlight !== null;

    homeBtn.classList.toggle('is-active', isHome);
    homeBtn.setAttribute('aria-current', isHome ? 'page' : 'false');
    sessionPane.hidden = isHome;
    homePane.hidden = !isHome;

    var workspace = snap ? str(snap.workspacePath) : '';
    sidebarWorkspace.textContent = workspace ? shortenWorkspacePath(workspace) : state.data ? 'No workspace' : '…';
    sidebarWorkspace.title = workspace || 'Active workspace';
    if (sidebarVersion.textContent !== state.versionLabel) sidebarVersion.textContent = state.versionLabel;
    updateDocumentTitle();
  }

  function updateDocumentTitle() {
    if (!state.authenticated || !state.data) {
      document.title = 'TruongCode Remote';
      return;
    }
    if (state.view === 'home') {
      document.title = 'Home · TruongCode Remote';
      return;
    }
    var snap = state.data.snapshot;
    var t = snap && snap.session ? str(snap.session.title).trim() : '';
    document.title = t ? t + ' · TruongCode Remote' : 'TruongCode Remote';
  }

  /* ================================================================= banners */

  function setActionError(message, fallback) {
    state.actionError = { message: safeErrorText(message, fallback || 'Something went wrong. Please try again.') };
    renderBanners();
  }

  function clearActionError() {
    if (!state.actionError) return;
    state.actionError = null;
    renderBanners();
  }

  function renderBanners() {
    var warnings = state.data && state.data.snapshot && Array.isArray(state.data.snapshot.warnings) ? state.data.snapshot.warnings : [];
    var sig = JSON.stringify([
      state.authenticated,
      state.connection,
      state.actionError ? state.actionError.message : '',
      warnings,
    ]);
    if (sig === state.bannerSig) {
      renderDrawerError();
      return;
    }
    state.bannerSig = sig;
    var frag = document.createDocumentFragment();
    if (state.authenticated) {
      if (state.connection === 'reconnecting' || state.connection === 'offline') {
        var isOffline = state.connection === 'offline';
        var connBanner = el('div', 'banner ' + (isOffline ? 'banner-error' : 'banner-warn'));
        connBanner.setAttribute('role', isOffline ? 'alert' : 'status');
        connBanner.appendChild(icon(isOffline ? 'wifi-off' : 'refresh'));
        connBanner.appendChild(el('span', 'banner-text', isOffline ? "You're offline. Showing the last synced view." : 'Connection lost. Reconnecting…'));
        var retry = el('button', 'banner-action');
        retry.type = 'button';
        retry.appendChild(icon('refresh'));
        retry.appendChild(el('span', '', 'Retry'));
        retry.addEventListener('click', retryConnection);
        connBanner.appendChild(retry);
        frag.appendChild(connBanner);
      }
      if (state.actionError) {
        var errBanner = el('div', 'banner banner-error');
        errBanner.setAttribute('role', 'alert');
        errBanner.appendChild(icon('alert-circle'));
        errBanner.appendChild(el('span', 'banner-text', state.actionError.message));
        var dismiss = el('button', 'banner-dismiss');
        dismiss.type = 'button';
        dismiss.setAttribute('aria-label', 'Dismiss error');
        dismiss.appendChild(icon('x'));
        dismiss.addEventListener('click', function () {
          state.actionError = null;
          renderBanners();
        });
        errBanner.appendChild(dismiss);
        frag.appendChild(errBanner);
      }
      warnings.forEach(function (warning) {
        var w = el('div', 'banner banner-warn');
        w.setAttribute('role', 'status');
        w.appendChild(icon('alert-triangle'));
        w.appendChild(el('span', 'banner-text', warning));
        frag.appendChild(w);
      });
    }
    banners.replaceChildren(frag);
    renderDrawerError();
  }

  function renderDrawerError() {
    if (!drawerError) return;
    var show = !!(state.actionError && state.drawerOpen);
    drawerError.hidden = !show;
    drawerError.textContent = show ? state.actionError.message : '';
  }

  function retryConnection() {
    if (!state.authenticated) return;
    announce('Reconnecting…');
    if (state.connection === 'offline' && typeof navigator !== 'undefined' && navigator.onLine === false) {
      // The browser knows it is offline; polling will recover once the network is back.
    }
    queueRefresh();
  }

  /* ============================================================== transcript */

  function partsOf(msg) {
    if (!msg || !Array.isArray(msg.parts)) return [];
    return msg.parts.filter(function (p) {
      return p && typeof p === 'object';
    });
  }

  function partType(part) {
    return str(part && part.type).toLowerCase();
  }

  function readToolCall(part) {
    return {
      name: str(pick(part, 'name', 'tool', 'toolName'), 'tool'),
      args: pick(part, 'arguments', 'args', 'input'),
    };
  }

  function stringifyOutput(value) {
    if (value === undefined || value === null) return '';
    if (typeof value === 'string') return value;
    try {
      return JSON.stringify(value, null, 2);
    } catch (_) {
      return String(value);
    }
  }

  function readToolResult(part) {
    var failed = reviewField(part, 'isError', 'is_error');
    // Older native receipts omit both flags. Only an explicit error can
    // represent cancellation. Tool prose is never evidence of outcome.
    if (part.is_error === undefined && part.isError === undefined) failed = false;
    var cancelled = part.cancelled === true;
    var unknown = typeof failed !== 'boolean' ||
      (part.cancelled !== undefined && typeof part.cancelled !== 'boolean') ||
      (part.truncated !== undefined && typeof part.truncated !== 'boolean') ||
      (cancelled && (!failed || part.truncated === true));
    return {
      name: str(pick(part, 'name', 'tool', 'toolName'), 'tool'),
      output: stringifyOutput(pick(part, 'output', 'result', 'content')),
      isError: failed === true,
      cancelled: cancelled && !unknown,
      unknown: unknown,
      truncated: part.truncated === true,
    };
  }

  function pairedToolResult(call, link) {
    if (!link) return null;
    var part = link.part;
    var result = readToolResult(part);
    var code = part.exit_code;
    var args = call.arguments;
    // A background launch, an inline legacy result or a failed tool does
    // not prove an exit. Require the exact native foreground bash pair.
    if (link.native && call.name === 'bash' && part.name === 'bash' && snapshot().transcriptOwner &&
        call.call_id && call.call_id === part.call_id && part.is_error === false &&
        !result.unknown && !result.cancelled && typeof part.output === 'string' &&
        args && typeof args === 'object' && !Array.isArray(args) && call.args === undefined &&
        call.input === undefined && typeof args.command === 'string' && args.command.trim() &&
        (args.background === undefined || args.background === false) &&
        Number.isInteger(code) && code >= 0 && code <= 0xffffffff &&
        reviewField(part, 'exitCode', 'exit_code') === code) {
      result.exitCode = code;
    }
    return result;
  }

  function parseArgs(raw) {
    if (raw === undefined || raw === null) return null;
    if (typeof raw === 'string') {
      var t = raw.trim();
      if (!t) return null;
      if ((t.charAt(0) === '{' && t.charAt(t.length - 1) === '}') || (t.charAt(0) === '[' && t.charAt(t.length - 1) === ']')) {
        try {
          return JSON.parse(t);
        } catch (_) {
          return raw;
        }
      }
      return raw;
    }
    return raw;
  }

  function argValue(args, keys) {
    for (var i = 0; i < keys.length; i++) {
      var v = args[keys[i]];
      if (typeof v === 'string' && v.trim()) return v.trim();
      if (typeof v === 'number' && isFinite(v)) return String(v);
    }
    return '';
  }

  function compactArgs(args) {
    try {
      return Object.keys(args)
        .slice(0, 4)
        .map(function (key) {
          var v = args[key];
          if (v !== null && typeof v === 'object') v = JSON.stringify(v);
          return key + '=' + oneLine(v, 60);
        })
        .join(', ');
    } catch (_) {
      return '';
    }
  }

  function summarizeArgs(name, rawArgs) {
    var args = parseArgs(rawArgs);
    if (args === null || args === undefined) return '';
    if (typeof args === 'string') return oneLine(args, 140);
    if (Array.isArray(args)) {
      return oneLine(
        args
          .map(function (v) {
            return v !== null && typeof v === 'object' ? JSON.stringify(v) : String(v);
          })
          .join(', '),
        140
      );
    }
    if (typeof args !== 'object') return oneLine(args, 140);
    if (!Object.keys(args).length) return '';
    var k = str(name).toLowerCase();
    var path = argValue(args, ['filePath', 'file_path', 'path', 'file', 'filename', 'target']);
    var cmd = argValue(args, ['command', 'cmd', 'script']);
    var pattern = argValue(args, ['pattern', 'query', 'regex', 'glob']);
    var url = argValue(args, ['url', 'uri']);
    if (k === 'read') {
      var offset = argValue(args, ['offset', 'start']);
      var limit = argValue(args, ['limit']);
      return (path || 'file') + (offset ? ':' + offset : '') + (limit ? '+' + limit : '');
    }
    if (k === 'bash' || k === 'shell') return oneLine(cmd || path || compactArgs(args), 160);
    if (k === 'grep') return oneLine((pattern ? '"' + pattern + '"' : '') + (path ? ' in ' + path : ''), 160) || compactArgs(args);
    if (k === 'glob') return oneLine((pattern || '') + (path ? ' in ' + path : ''), 160) || compactArgs(args);
    if (k === 'webfetch' || k === 'fetch') return oneLine(url || compactArgs(args), 160);
    if (k === 'todowrite' || k === 'todo') {
      var todos = args.todos || args.items;
      if (Array.isArray(todos)) return todos.length + (todos.length === 1 ? ' item' : ' items');
      return compactArgs(args);
    }
    if (k === 'task' || k === 'subagent') return oneLine(argValue(args, ['description', 'title', 'prompt', 'agent']) || compactArgs(args), 140);
    if (path) return oneLine(path, 150);
    for (var i = 0; i < ['path', 'filePath', 'file_path', 'command', 'pattern', 'url', 'query', 'description', 'title', 'reason'].length; i++) {
      var key = ['path', 'filePath', 'file_path', 'command', 'pattern', 'url', 'query', 'description', 'title', 'reason'][i];
      if (typeof args[key] === 'string' && args[key].trim()) return oneLine(args[key], 140);
    }
    return oneLine(compactArgs(args), 160);
  }

  function formatArgsForDisplay(rawArgs) {
    var parsed = parseArgs(rawArgs);
    if (parsed === null || parsed === undefined) return '';
    if (typeof parsed === 'string') return clipText(parsed, 12000);
    try {
      return clipText(JSON.stringify(parsed, null, 2), 12000);
    } catch (_) {
      return clipText(String(parsed), 12000);
    }
  }

  function firstOutputLine(result) {
    if (!result) return '';
    var lines = str(result.output).split('\n');
    for (var i = 0; i < lines.length; i++) {
      var t = lines[i].trim();
      if (t) return oneLine(t, 90);
    }
    return '';
  }

  function buildToolRow(detailKey, call, result, busy) {
    var details = el('details', 'tool-row');
    details.setAttribute('data-key', detailKey);
    var name = str(call && call.name) || str(result && result.name) || 'tool';
    var args = call ? call.args : undefined;
    var summary = el('summary');
    summary.appendChild(icon('chevron-right', 'tool-chevron'));
    var iconWrap = el('span', 'tool-icon');
    iconWrap.appendChild(icon(toolIconName(name)));
    summary.appendChild(iconWrap);
    summary.appendChild(el('span', 'tool-name', toolDisplayName(name)));
    var targetText = call ? summarizeArgs(name, args) : 'Unmatched output';
    if (!targetText && result) targetText = firstOutputLine(result);
    var target = el('span', 'tool-target', targetText || '\u00a0');
    target.title = targetText || toolDisplayName(name);
    summary.appendChild(target);

    var status = el('span', 'tool-status');
    if (!call) {
      status.appendChild(icon('circle'));
      status.appendChild(el('span', 'sr-only', 'No matching call'));
    } else if (result) {
      if (result.unknown) {
        status.appendChild(icon('alert-circle'));
        status.appendChild(el('span', 'sr-only', 'Unknown outcome'));
      } else if (result.cancelled) {
        status.classList.add('is-error');
        status.appendChild(icon('square'));
        status.appendChild(el('span', 'sr-only', 'Cancelled'));
      } else if (result.isError || result.exitCode > 0) {
        status.classList.add('is-error');
        status.appendChild(icon('x-circle'));
        status.appendChild(el('span', 'sr-only', 'Failed'));
      } else {
        status.classList.add('is-done');
        status.appendChild(icon('check'));
        status.appendChild(el('span', 'sr-only', 'Completed'));
      }
    } else if (busy) {
      status.classList.add('is-running');
      var spinner = el('span', 'spinner');
      spinner.setAttribute('aria-hidden', 'true');
      status.appendChild(spinner);
      status.appendChild(el('span', 'sr-only', 'Running'));
    } else {
      status.appendChild(icon('circle'));
      status.appendChild(el('span', 'sr-only', 'No result recorded'));
    }
    if (result && result.exitCode !== undefined) {
      status.appendChild(el('span', 'sr-only', ' (exit code ' + result.exitCode + ')'));
    }
    status.title = status.textContent;
    summary.appendChild(status);
    details.appendChild(summary);

    var detail = el('div', 'tool-detail');
    var argsText = formatArgsForDisplay(args);
    if (argsText) {
      var argsGroup = el('div', 'tool-detail-group');
      argsGroup.appendChild(el('p', 'tool-detail-label', 'Arguments'));
      argsGroup.appendChild(el('pre', 'tool-pre', argsText));
      detail.appendChild(argsGroup);
    }
    if (result) {
      var outGroup = el('div', 'tool-detail-group');
      if (!call) outGroup.appendChild(el('p', 'tool-note', 'This output could not be matched to a specific call.'));
      else if (result.unknown) outGroup.appendChild(el('p', 'tool-note', 'The recorded status is inconsistent.'));
      else if (result.cancelled) outGroup.appendChild(el('p', 'tool-note', 'Tool call cancelled. Check for partial changes before retrying.'));
      else if (result.exitCode !== undefined) outGroup.appendChild(el('p', 'tool-note', 'Command exited with code ' + result.exitCode + '.'));
      outGroup.appendChild(el('p', 'tool-detail-label', result.isError ? 'Error output' : 'Result'));
      var output = el('pre', 'tool-pre' + (result.isError ? ' is-error' : ''), result.output ? clipText(result.output, 16000) : '(no output)');
      if (call && result.output && /^(read|glob|grep|list|bash|edit|write|apply_patch|webfetch)$/.test(name)) {
        output.classList.add('chat-find-output');
      }
      outGroup.appendChild(output);
      if (result.truncated) outGroup.appendChild(el('p', 'tool-note', 'Output was truncated by the tool.'));
      detail.appendChild(outGroup);
    } else if (busy) {
      detail.appendChild(el('p', 'tool-empty', 'Waiting for the tool to finish…'));
    } else {
      detail.appendChild(el('p', 'tool-empty', 'No result was recorded for this call.'));
    }
    details.appendChild(detail);
    return details;
  }

  function buildStepMetaChip(part) {
    var modelId = str(pick(part, 'model_id', 'modelId'));
    var modelName = modelId ? modelLabelFromId(modelId) : '';
    var input = finiteNumber(pick(part, 'input_tokens', 'inputTokens'), 0);
    var output = finiteNumber(pick(part, 'output_tokens', 'outputTokens'), 0);
    var cacheRead = finiteNumber(pick(part, 'cache_read_tokens', 'cacheReadTokens'), 0);
    var cacheWrite = finiteNumber(pick(part, 'cache_write_tokens', 'cacheWriteTokens'), 0);
    var cost = finiteNumber(pick(part, 'cost_usd', 'costUsd'), 0);
    var bits = [];
    if (modelName) bits.push(modelName);
    var inTok = formatTokenCount(input);
    var outTok = formatTokenCount(output);
    if (inTok) bits.push(inTok + ' in');
    if (outTok) bits.push(outTok + ' out');
    var costText = formatCost(cost);
    if (costText) bits.push(costText);
    if (!bits.length) bits.push('Step');
    var chip = el('span', 'meta-chip');
    chip.appendChild(icon('sparkles'));
    chip.appendChild(el('span', '', bits.join(' · ')));
    var titleBits = ['Step'];
    if (modelId) titleBits.push('model ' + modelId);
    titleBits.push('input ' + Math.round(input) + ' tokens');
    titleBits.push('output ' + Math.round(output) + ' tokens');
    if (cacheRead) titleBits.push('cache read ' + Math.round(cacheRead));
    if (cacheWrite) titleBits.push('cache write ' + Math.round(cacheWrite));
    if (cost) titleBits.push('cost ' + formatCost(cost));
    chip.title = titleBits.join(' · ');
    return chip;
  }

  function appendMetaChip(body, chip) {
    var last = body.lastElementChild;
    if (!last || !last.classList || !last.classList.contains('meta-row')) {
      last = el('div', 'meta-row');
      body.appendChild(last);
    }
    last.appendChild(chip);
  }

  function buildReasoning(part, key) {
    var text = str(part.text);
    if (!text.trim()) return null;
    var details = el('details', 'reasoning');
    details.setAttribute('data-key', key);
    var summary = el('summary');
    summary.appendChild(icon('sparkles', 'reason-icon'));
    summary.appendChild(el('span', '', 'Reasoning'));
    var preview = oneLine(text.replace(/[#*_`>]/g, ''), 90);
    summary.appendChild(el('span', 'reasoning-preview', preview));
    summary.appendChild(icon('chevron-right', 'reason-chevron'));
    details.appendChild(summary);
    var body = el('div', 'reasoning-body md');
    body.appendChild(renderMarkdown(text));
    details.appendChild(body);
    return details;
  }

  function buildCompaction(part, key) {
    var summaryText = str(pick(part, 'summary', 'text'));
    var details = el('details', 'compaction');
    details.setAttribute('data-key', key);
    var summary = el('summary');
    summary.appendChild(icon('layers'));
    summary.appendChild(el('span', '', 'Context compacted'));
    summary.appendChild(icon('chevron-right', 'reason-chevron'));
    details.appendChild(summary);
    var body = el('div', 'compaction-body md');
    if (summaryText.trim()) body.appendChild(renderMarkdown(summaryText));
    else body.appendChild(el('p', '', 'Earlier context was compacted into a summary.'));
    details.appendChild(body);
    return details;
  }

  // Starters fill only a clean empty draft. Even whitespace may be an
  // intentional edit, and a different tab may have the only saved copy.
  function suggestionOwner() {
    var draft = state.drafts[state.draftKey];
    if (!draft || draft.issue || draft.dirty || draft.text || promptInput.value ||
        state.promptComposing || state.sending || state.actionInFlight || !state.authenticated ||
        state.view !== 'session' || overlayContainer() || pendingPermissions().length ||
        state.draftKey !== draftKeyFor(snapshot())) return null;
    var owner = sendPressOwner();
    return owner && JSON.stringify([owner, snapshot().picker, state.draftRevision]);
  }

  function cancelSuggestionPress() {
    if (state.suggestionPress) state.suggestionPress = { cancelled: true };
  }

  function updateSuggestions() {
    var empty = transcriptEl.firstElementChild;
    var row = empty && empty.classList.contains('empty-state') && empty.querySelector('.suggestion-row');
    if (!row) {
      state.suggestionPress = null;
      return;
    }
    var owner = suggestionOwner();
    if (state.suggestionPress && state.suggestionPress.owner !== owner) cancelSuggestionPress();
    row.hidden = promptInput.value.length !== 0;
    for (var i = 0; i < row.children.length; i++) row.children[i].disabled = !owner;
  }

  function bindSuggestion(button, text) {
    function remember() {
      state.suggestionPress = { button: button, owner: suggestionOwner() };
    }
    button.addEventListener('pointerdown', remember);
    button.addEventListener('pointercancel', cancelSuggestionPress);
    button.addEventListener('keydown', function (event) {
      if (event.key !== 'Enter' && event.key !== ' ') return;
      if (event.repeat || event.isComposing || event.keyCode === 229) event.preventDefault();
      else remember();
    });
    button.addEventListener('click', function (event) {
      if (!transcriptEl.contains(button) || button.disabled) return;
      var press = state.suggestionPress;
      state.suggestionPress = null;
      checkStoredDraft();
      var owner = suggestionOwner();
      if (!owner || (press && (press.button !== button || press.owner !== owner))) return;
      setComposerValue(text);
      focusComposer();
      if (plainTap(event)) {
        state.dismissalTap = pendingTap('starter', event);
        finishDismissal('starter', true);
      }
    });
  }

  function buildEmptyState(snap, workspaceName) {
    var wrap = el('div', 'empty-state');
    var mark = el('div', 'empty-mark');
    mark.appendChild(icon('sparkles'));
    wrap.appendChild(mark);
    wrap.appendChild(el('h2', 'empty-title', 'Start a prompt'));
    var sub = snap && snap.session
      ? 'TruongCode is ready in ' + workspaceName + '. Ask for a change, a review, or a quick question.'
      : 'Send a message and TruongCode will start a new session' + (workspaceName ? ' in ' + workspaceName : '') + '.';
    wrap.appendChild(el('p', 'empty-sub', sub));
    var suggestions = ['Explain this codebase', 'Find and fix a failing test', 'Review my latest changes'];
    var row = el('div', 'suggestion-row');
    suggestions.forEach(function (text) {
      var b = el('button', 'suggestion');
      b.type = 'button';
      b.setAttribute('data-suggestion', text);
      bindSuggestion(b, text);
      b.appendChild(icon('arrow-up'));
      b.appendChild(el('span', '', text));
      row.appendChild(b);
    });
    wrap.appendChild(row);
    return wrap;
  }

  function buildTypingRow() {
    var row = el('div', 'typing-row');
    row.setAttribute('aria-hidden', 'true');
    var dots = el('span', 'typing-dots');
    dots.appendChild(el('span'));
    dots.appendChild(el('span'));
    dots.appendChild(el('span'));
    row.appendChild(dots);
    row.appendChild(el('span', '', 'TruongCode is working…'));
    return row;
  }

  function buildUserMessage(msg) {
    var parts = partsOf(msg);
    var bubble = el('div', 'user-bubble');
    var md = el('div', 'md');
    var added = false;
    parts.forEach(function (part) {
      var type = partType(part);
      if (type === 'text' || (type !== 'reasoning' && type !== 'tool_call' && type !== 'tool_result' && type !== 'step_meta' && type !== 'compaction' && typeof part.text === 'string')) {
        var text = str(part.text);
        if (text.trim()) {
          md.appendChild(renderMarkdown(text));
          added = true;
        }
      }
    });
    if (!added) return null;
    bubble.appendChild(md);
    var article = el('article', 'msg msg-user');
    article.setAttribute('aria-label', 'You');
    article.appendChild(bubble);
    return article;
  }

  function buildAssistantMessage(msg, msgKey, links, busy) {
    var parts = partsOf(msg);
    var body = el('div', 'assistant-body');
    var toolGroup = null;

    function ensureToolGroup() {
      if (!toolGroup) {
        toolGroup = el('div', 'tool-group');
        body.appendChild(toolGroup);
      }
      return toolGroup;
    }

    parts.forEach(function (part, index) {
      var type = partType(part);
      var key = msgKey + ':' + index;
      if (type !== 'tool_call') toolGroup = null;
      if (type === 'text') {
        var text = str(part.text);
        if (!text.trim()) return;
        var md = el('div', 'md');
        md.appendChild(renderMarkdown(text));
        body.appendChild(md);
        return;
      }
      if (type === 'reasoning') {
        var reasoning = buildReasoning(part, key);
        if (reasoning) body.appendChild(reasoning);
        return;
      }
      if (type === 'tool_call') {
        var call = readToolCall(part);
        var link = links.get(part);
        ensureToolGroup().appendChild(buildToolRow(key, call, pairedToolResult(part, link), busy && link !== undefined));
        return;
      }
      if (type === 'tool_result') {
        if (!links.has(part)) ensureToolGroup().appendChild(buildToolRow(key, null, readToolResult(part), false));
        return;
      }
      if (type === 'step_meta') {
        appendMetaChip(body, buildStepMetaChip(part));
        return;
      }
      if (type === 'compaction') {
        body.appendChild(buildCompaction(part, key));
        return;
      }
      // Unknown part types: render their text when they carry one, otherwise
      // ignore them quietly so newer servers never break the transcript.
      if (typeof part.text === 'string' && part.text.trim()) {
        var fallback = el('div', 'md');
        fallback.appendChild(renderMarkdown(part.text));
        body.appendChild(fallback);
      }
    });

    if (!body.childNodes.length) return null;
    var article = el('article', 'msg msg-assistant');
    article.setAttribute('aria-label', 'TruongCode');
    article.appendChild(body);
    return article;
  }

  function buildToolMessage(msg, msgKey, links) {
    var parts = partsOf(msg);
    var body = el('div', 'assistant-body');
    var group = el('div', 'tool-group');
    var any = false;
    parts.forEach(function (part, index) {
      var type = partType(part);
      if (type === 'tool_result') {
        if (links.has(part)) return;
        group.appendChild(buildToolRow(msgKey + ':' + index, null, readToolResult(part), false));
        any = true;
      } else if (type === 'text') {
        var text = str(part.text);
        if (text.trim()) {
          var md = el('div', 'md');
          md.appendChild(renderMarkdown(text));
          body.appendChild(md);
          any = true;
        }
      }
    });
    if (group.childNodes.length) body.appendChild(group);
    if (!any || !body.childNodes.length) return null;
    var article = el('article', 'msg msg-tool');
    article.setAttribute('aria-label', 'Tool output');
    article.appendChild(body);
    return article;
  }

  function buildSystemMessage(msg, msgKey) {
    var parts = partsOf(msg);
    var text = parts
      .map(function (p) {
        return str(p.text);
      })
      .filter(function (t) {
        return t.trim();
      })
      .join('\n');
    if (!text.trim()) return null;
    var article = el('article', 'msg msg-system');
    article.setAttribute('aria-label', 'System note');
    var chip = el('div', 'system-chip');
    chip.appendChild(icon('info'));
    chip.appendChild(el('span', '', oneLine(text, 600)));
    article.appendChild(chip);
    return article;
  }

  function finishTranscriptScroll() {
    window.clearTimeout(state.scrollAdjustTimer);
    state.scrollAdjusting = false;
    state.jumpFrom = null;
    evaluateScrollPosition();
  }

  function interruptTranscriptJump() {
    if (state.jumpFrom === null) return;
    // Stop a pending native smooth scroll at the reader's current position.
    transcriptScroll.scrollTop = transcriptScroll.scrollTop;
    finishTranscriptScroll();
  }

  function visibleTranscriptRow(nodes, top) {
    var height = transcriptScroll.clientHeight;
    if (!height) return null;
    // Both offsets and scrollTop use layout pixels, including at zoom.
    // Only nodes retained by the current render can anchor that render.
    // The live list is already in layout order. Avoid scanning the whole
    // conversation on each scroll event, especially near the bottom.
    var first = 0;
    if (nodes === transcriptEl.children) {
      var end = nodes.length;
      while (first < end) {
        var mid = Math.floor((first + end) / 2);
        var node = nodes[mid];
        if (node.offsetParent !== transcriptScroll) break;
        if (node.offsetTop + node.offsetHeight <= top) first = mid + 1;
        else end = mid;
      }
    }
    for (var i = first; i < nodes.length; i++) {
      var row = nodes[i];
      if (row.tagName !== 'ARTICLE' || row.parentNode !== transcriptEl ||
          row.offsetParent !== transcriptScroll) continue;
      var start = row.offsetTop;
      if (start < top + height && start + row.offsetHeight > top) {
        return { row: row, offset: start - top };
      }
    }
    return null;
  }

  function viewportOwner() {
    var snap = snapshot();
    return state.authenticated && state.view === 'session' && !document.hidden &&
      !pendingPermissions().length && snap ? snap.transcriptOwner : null;
  }

  // A resize callback runs after line wrapping has changed. Remember only
  // the live article and its offset while this conversation is displayed.
  function rememberTranscriptViewport() {
    var owner = viewportOwner();
    state.transcriptViewport = owner && transcriptScroll.clientHeight ? {
      owner: owner,
      width: transcriptScroll.clientWidth,
      height: transcriptScroll.clientHeight,
      anchor: state.pinnedToBottom ? null : visibleTranscriptRow(transcriptEl.children, transcriptScroll.scrollTop),
    } : null;
  }

  function resizeTranscript() {
    var saved = state.transcriptViewport;
    if (!saved || saved.owner !== viewportOwner()) {
      state.transcriptViewport = null;
      return false;
    }
    if (!transcriptScroll.clientHeight || (saved.width === transcriptScroll.clientWidth &&
        saved.height === transcriptScroll.clientHeight)) return false;
    if (state.pinnedToBottom) {
      scrollToBottom(false);
    } else if (saved.anchor) {
      var row = saved.anchor.row;
      if (row.parentNode === transcriptEl && row.offsetParent === transcriptScroll) {
        // The same paragraph may have become shorter after a rotation.
        var offset = Math.max(saved.anchor.offset, Math.min(0, 20 - row.offsetHeight));
        transcriptScroll.scrollTop = row.offsetTop - offset;
      }
    }
    evaluateScrollPosition();
    return true;
  }

  function scrollToBottom(smooth) {
    if (state.view !== 'session') return;
    state.scrollAdjusting = true;
    state.jumpFrom = smooth ? transcriptScroll.scrollTop : null;
    try {
      transcriptScroll.scrollTo({ top: transcriptScroll.scrollHeight, behavior: smooth ? 'smooth' : 'auto' });
    } catch (_) {
      transcriptScroll.scrollTop = transcriptScroll.scrollHeight;
    }
    window.clearTimeout(state.scrollAdjustTimer);
    // Long jumps can still be in motion when another poll lands. Wait
    // for native completion, with a fallback for engines without scrollend.
    state.scrollAdjustTimer = window.setTimeout(finishTranscriptScroll, smooth ? 2000 : 70);
  }

  function updateJumpButton() {
    var snap = snapshot();
    var hasContent = messagesForActive().length > 0 || !!(snap && snap.busy);
    var show = state.view === 'session' && state.authenticated && !state.pinnedToBottom && hasContent;
    jumpLatest.hidden = !show;
  }

  function evaluateScrollPosition() {
    if (state.view !== 'session') {
      updateJumpButton();
      return;
    }
    var dist = transcriptScroll.scrollHeight - transcriptScroll.scrollTop - transcriptScroll.clientHeight;
    if (dist <= 72) {
      state.pinnedToBottom = true;
    } else if (!state.scrollAdjusting) {
      state.pinnedToBottom = false;
    }
    rememberTranscriptViewport();
    updateJumpButton();
  }

  function captureFocusKey(root) {
    var active = document.activeElement;
    if (!active || !root || !root.contains(active)) return null;
    var holder = active.closest ? active.closest('[data-focus-key]') : null;
    return holder ? holder.getAttribute('data-focus-key') : null;
  }

  function restoreFocusKey(root, key) {
    if (!key || !root) return;
    var nodes = root.querySelectorAll('[data-focus-key]');
    for (var i = 0; i < nodes.length; i++) {
      if (nodes[i].getAttribute('data-focus-key') === key) {
        try {
          if (!nodes[i].disabled) nodes[i].focus({ preventScroll: true });
        } catch (_) {}
        return;
      }
    }
  }

  // The paired action target can change during a single chat. Disclosure
  // instead follows the original workspace, chat generation and message.
  function transcriptOwner(raw, snap) {
    var session = raw.session;
    if (!session || !snap.workspacePath || !snap.session || typeof session.id !== 'string' || !session.id ||
        reviewField(raw, 'workspacePath', 'workspace_path') !== snap.workspacePath ||
        reviewField(session, 'parentId', 'parent_id') !== snap.session.parentId ||
        !Number.isSafeInteger(snap.pickerCreatedAt) || snap.pickerCreatedAt <= 0 ||
        reviewField(session, 'createdAt', 'created_at') !== snap.pickerCreatedAt ||
        ((session.workspacePath !== undefined || session.workspace_path !== undefined) &&
         reviewField(session, 'workspacePath', 'workspace_path') !== snap.workspacePath)) return null;
    return JSON.stringify([snap.workspacePath, session.id, snap.session.parentId, snap.pickerCreatedAt]);
  }

  function exactToolName(part) {
    var name = pick(part, 'name', 'tool', 'toolName');
    if (typeof name !== 'string' || !name.trim() ||
        (part.name !== undefined && part.name !== name) ||
        (part.tool !== undefined && part.tool !== name) ||
        (part.toolName !== undefined && part.toolName !== name)) return null;
    return name;
  }

  // A provider may restart its call IDs at every step. Record links to
  // actual part objects, never to IDs shared by unrelated transcript rows.
  function toolLinks(messages, rows) {
    var links = new Map();
    var pending = new Map();
    function closeBatch() {
      pending.forEach(function (slot) {
        // A duplicate ID or duplicate matching result is ambiguous.
        if (!slot || (slot.conflict && !slot.result)) return;
        links.set(slot.call.part, slot.result);
        if (slot.result) {
          slot.result.native = slot.result.role === 'tool' && !slot.conflict;
          links.set(slot.result.part, slot.call);
        }
      });
      pending.clear();
    }

    messages.forEach(function (msg) {
      var key = msg && 'm' + msg.id;
      var row = rows.get(key);
      if (!row || row.role === 'system') {
        closeBatch();
        return;
      }
      // Older histories can finish a batch with leading user or assistant
      // results. A new prompt or reply starts a different batch.
      var leading = row.role === 'user' || row.role === 'assistant';
      var hasResult = false;
      row.parts.forEach(function (part, index) {
        if (leading && part.type !== 'tool_result' && part.type !== 'step_meta') {
          closeBatch();
          leading = false;
        }
        if (part.type !== 'tool_result' && !(row.role === 'assistant' && part.type === 'tool_call')) return;
        var id = reviewField(part, 'callId', 'call_id');
        if (typeof id !== 'string' || !id.trim()) {
          // A conflicting spelling cannot leave an apparently unique
          // neighbor eligible to claim either of its possible IDs.
          [part.callId, part.call_id].forEach(function (candidate) {
            if (typeof candidate === 'string' && (part.type === 'tool_call' || pending.has(candidate))) {
              pending.set(candidate, null);
            }
          });
          return;
        }
        var name = exactToolName(part);
        var position = { key: key, index: index, part: part, role: row.role };
        if (part.type === 'tool_call') {
          pending.set(id, !name || pending.has(id) ? null : { call: position, result: null, name: name });
          return;
        }
        hasResult = true;
        var slot = pending.get(id);
        if (!slot) return;
        if (name && slot.name !== name) {
          slot.conflict = true;
          return;
        }
        if (!name || slot.result) pending.set(id, null);
        else slot.result = position;
      });
      if (leading && (row.role === 'assistant' || !hasResult)) closeBatch();
    });
    closeBatch();
    return links;
  }

  // Hidden foreign rows must still interrupt an open tool batch. Keep
  // only the boundary in the render signature, never the foreign content.
  function transcriptSequence(snap, messages) {
    if (!snap || !Array.isArray(snap.messages) || snap.messages.length === messages.length) return messages;
    var active = new Set(messages);
    return snap.messages.map(function (row) { return active.has(row) ? row : null; });
  }

  function transcriptIndex(messages, sessionId) {
    var rows = new Map();
    messages.forEach(function (msg) {
      if (!msg || typeof msg !== 'object') return;
      var key = 'm' + msg.id;
      var created = reviewField(msg, 'createdAt', 'created_at');
      var parts = partsOf(msg);
      var trusted = typeof msg.id === 'string' && msg.id && msg.id[0] !== '#' && !rows.has(key) &&
        ['user', 'assistant', 'tool', 'system'].indexOf(msg.role) !== -1 &&
        reviewField(msg, 'sessionId', 'session_id') === sessionId &&
        Number.isSafeInteger(created) && created > 0 && Array.isArray(msg.parts) && parts.length === msg.parts.length;
      rows.set(key, trusted ? { created: created, role: msg.role, parts: parts } : null);
    });
    return { rows: rows, links: toolLinks(messages, rows) };
  }

  // These indexes live only for this render. Never retain detached nodes
  // or let their delayed toggle events change a newer disclosure.
  function transcriptContinuity(previous, snap, after) {
    if (!previous || !snap || !snap.transcriptOwner || previous.snapshot.transcriptOwner !== snap.transcriptOwner ||
        previous.pendingPermissions.length || pendingPermissions().length) return null;
    var messages = messagesForActive(previous.snapshot);
    var before = transcriptIndex(transcriptSequence(previous.snapshot, messages), snap.session.id);
    var rows = new Map();
    before.rows.forEach(function (old, key) {
      var next = after.rows.get(key);
      if (old && next && old.created === next.created && old.role === next.role) {
        rows.set(key, { old: old.parts, next: next.parts });
      }
    });
    return { rows: rows, before: before, after: after };
  }

  function sameToolDisclosure(old, next, continuity) {
    var before = continuity.before.links.get(old);
    var after = continuity.after.links.get(next);
    if (partType(old) === 'tool_result' && !before && !after) return true;
    if (before === undefined || after === undefined) return false;
    // A waiting call can receive a new result. Never disclose an existing
    // row that switched owners, moved, or replaced a previously paired row.
    if (!before) return !after || !continuity.before.rows.has(after.key);
    return !!after && before.key === after.key && before.index === after.index &&
      continuity.rows.has(before.key) && JSON.stringify(before.part) === JSON.stringify(after.part);
  }

  function liveDisclosures(continuity) {
    var saved = new Map();
    if (!continuity) return saved;
    transcriptEl.querySelectorAll('details[data-key]').forEach(function (details) {
      var focused = details.firstElementChild === document.activeElement;
      if (!details.open && !focused) return;
      var key = details.getAttribute('data-key');
      var colon = key.lastIndexOf(':');
      var row = continuity.rows.get(key.slice(0, colon));
      if (!row) return;
      var index = Number(key.slice(colon + 1));
      var part = row.old[index];
      if (!part || JSON.stringify(part) !== JSON.stringify(row.next[index])) return;
      if ((partType(part) === 'tool_call' || partType(part) === 'tool_result') &&
          !sameToolDisclosure(part, row.next[index], continuity)) return;
      saved.set(key, { open: details.open, focused: focused });
    });
    return saved;
  }

  function reusableTranscriptRows(continuity) {
    var current = new Map();
    if (!continuity) return current;
    Array.from(transcriptEl.children).forEach(function (article) {
      var key = article.getAttribute('data-msg-key');
      var row = continuity.rows.get(key);
      if (!row || JSON.stringify(row.old) !== JSON.stringify(row.next)) return;
      var tools = false;
      for (var i = 0; i < row.next.length; i++) {
        var kind = partType(row.next[i]);
        if (kind === 'tool_call' || kind === 'tool_result') {
          if (!sameToolDisclosure(row.old[i], row.next[i], continuity)) return;
          tools = true;
        }
      }
      current.set(key, { article: article, tools: tools });
    });
    return current;
  }

  // The same call can gain a result from a later message, or its status
  // can change when the turn finishes. Always re-evaluate consumption and
  // compare tool groups before retaining their surrounding message.
  function sameToolGroups(before, after) {
    var old = before.querySelectorAll('.tool-group');
    var next = after.querySelectorAll('.tool-group');
    return old.length === next.length && Array.from(old).every(function (group, i) {
      return group.isEqualNode(next[i]);
    });
  }

  function showTranscriptRows(nodes) {
    // Even moving a node into a temporary fragment drops native selection,
    // focused Copy controls and nested scroll positions. Keep stable rows
    // connected, then insert each new run before the next retained row.
    // Never restore a selection across messages inserted or replaced while
    // focus was in Find. Unchanged rows may still move together on trim.
    if (chatFind && chatFind.selection) {
      var saved = chatFind.selection;
      var from = nodes.indexOf(saved.anchor.parentElement.closest('article'));
      var to = nodes.indexOf(saved.focus.parentElement.closest('article'));
      if (from < 0 || to < 0) chatFind.selection = null;
      for (var i = Math.min(from, to); chatFind.selection && i < Math.max(from, to); i++) {
        if (nodes[i].nextElementSibling !== nodes[i + 1]) chatFind.selection = null;
      }
    }
    var live = new Set(nodes);
    Array.from(transcriptEl.children).forEach(function (node) {
      if (!live.has(node)) node.remove();
    });
    var cursor = transcriptEl.firstElementChild;
    var added = document.createDocumentFragment();
    nodes.forEach(function (node) {
      if (node.parentNode !== transcriptEl) {
        added.appendChild(node);
        return;
      }
      if (added.firstChild) transcriptEl.insertBefore(added, cursor);
      if (cursor === node) cursor = cursor.nextElementSibling;
      else transcriptEl.insertBefore(node, cursor);
    });
    if (added.firstChild) transcriptEl.appendChild(added);
  }

  /* ========================================================== Find in chat */

  // Search the displayed Markdown, never message JSON, tool arguments,
  // reasoning, clipped summaries, URL attributes or composer controls.
  function eachFindRun(visit) {
    var blocks = transcriptEl.querySelectorAll(
      'article .md :is(p, h3, h4, h5, blockquote, li, pre), article details[open] pre.chat-find-output'
    );
    var hidden = '[hidden], [inert], [aria-hidden="true"], .sr-only, .reasoning, details:not([open])';
    var article;
    var run = 0;
    blocks.forEach(function (block) {
      if (block.closest(hidden)) return;
      var row = block.closest('article');
      if (row !== article) {
        article = row;
        run = 0;
      }
      var pieces = [];
      var text = '';
      function flush() {
        if (text) visit(text, pieces, article.dataset.msgKey, run++);
        text = '';
        pieces = [];
      }
      function add(node) {
        if (node.nodeType === 3 && node.data) {
          pieces.push({ node: node, from: text.length });
          text += node.data;
        } else if (node.nodeType === 1) {
          if (node.matches(hidden + ', br, button, input, select, textarea, summary') ||
              node.style.display === 'none' || node.style.visibility === 'hidden') flush();
          else node.childNodes.forEach(add);
        }
      }
      add(block);
      flush();
    });
  }

  function findRange(pieces, start, end) {
    function pieceAt(offset) {
      var lo = 0;
      var hi = pieces.length;
      while (lo + 1 < hi) {
        var mid = Math.floor((lo + hi) / 2);
        if (pieces[mid].from <= offset) lo = mid;
        else hi = mid;
      }
      return lo;
    }
    var left = pieceAt(start);
    var right = pieceAt(end - 1);
    var range = document.createRange();
    range.setStart(pieces[left].node, start - pieces[left].from);
    range.setEnd(pieces[right].node, end - pieces[right].from);
    return range;
  }

  // Match desktop literal Find (src/lib/textSearch.ts). A plain query
  // also finds accents. Explicit marks constrain it. Fold graphemes, not
  // code units, so a hit on e.g. "ss" always selects the original ß.
  var findLatin = { ø: 'o', ł: 'l', đ: 'd', ð: 'd', œ: 'oe', æ: 'ae', þ: 'th', ħ: 'h', ŧ: 't' };

  function literalMatches(query) {
    var accents = /[\u0300-\u036f\u1ab0-\u1aff\u1dc0-\u1dff\ufe20-\ufe2føłđ]/iu.test(
      query.replace(/İ/g, 'i').normalize('NFD')
    );
    function fold(value) {
      var lower = value.normalize('NFKC').toLowerCase()
        .replace(/ß/g, 'ss').replace(/ς/g, 'σ').replace(/i\u0307|ı/g, 'i');
      return accents ? lower : lower.normalize('NFD')
        .replace(/[\u0300-\u036f\u1ab0-\u1aff\u1dc0-\u1dff\ufe20-\ufe2f]/gu, '')
        .replace(/[øłđðœæþħŧ]/g, function (letter) { return findLatin[letter]; });
    }

    // Stream folded units through a prefix matcher. Only the last needle's
    // worth of source offsets is needed, even in a dense or expanding row.
    var needle = fold(query);
    var prefix = new Uint16Array(needle.length);
    for (var i = 1, length = 0; i < needle.length; i++) {
      while (length && needle[i] !== needle[length]) length = prefix[length - 1];
      if (needle[i] === needle[length]) length++;
      prefix[i] = length;
    }
    var starts = new Uint32Array(needle.length);
    var recent = new Map();
    return function (text, hit) {
      if (!needle) return;
      if (!/[^\x00-\x7f]/.test(text)) {
        var lower = text.toLowerCase();
        for (var at = lower.indexOf(needle); at >= 0; at = lower.indexOf(needle, at + needle.length)) {
          hit(at, at + needle.length);
        }
        return;
      }
      var matched = 0;
      var cursor = 0;
      var lastEnd = 0;
      function accept(segment, start) {
        var folded = recent.get(segment);
        if (folded === undefined) {
          folded = fold(segment);
          if (recent.size < 64 && segment.length <= 16) recent.set(segment, folded);
        }
        for (var n = 0; n < folded.length; n++) {
          starts[cursor] = start;
          cursor = (cursor + 1) % needle.length;
          while (matched && folded[n] !== needle[matched]) matched = prefix[matched - 1];
          if (folded[n] === needle[matched]) matched++;
          if (matched !== needle.length) continue;
          matched = 0;
          // Two normalized matches may describe a single original glyph.
          if (starts[cursor] < lastEnd) continue;
          lastEnd = start + segment.length;
          hit(starts[cursor], lastEnd);
        }
      }
      if (textSegments) {
        for (var part of textSegments.segment(text)) accept(part.segment, part.index);
      } else {
        var clusters = /\P{Mark}\p{Mark}*|\p{Mark}+/gu;
        var cluster;
        while ((cluster = clusters.exec(text)) !== null) accept(cluster[0], cluster.index);
      }
    };
  }

  // Keep the count and navigation exact even for dense matches. Only a
  // small set of live ranges is ever handed to the browser for painting.
  function findInTranscript(query, wanted, previous, continuity, previousTotal) {
    var matches = { total: 0, index: 0, active: null, ranges: [], point: null };
    if (!query || query.length > findInput.maxLength) return matches;
    var scan = literalMatches(query);
    var windowStart = Math.max(0, Math.min(wanted - 64, previousTotal - 128));
    eachFindRun(function (text, pieces, key, run) {
      // A preceding disclosure or history trim can change the ordinal.
      // Trust the live text, or the same run in a verified streaming row.
      var same = previous && (previous.node === pieces[0].node ||
        (!previous.node.isConnected && previous.key === key && previous.run === run &&
          continuity && continuity.rows.has(key)));
      scan(text, function (start, end) {
        var index = matches.total++;
        var chosen = previous ? same && previous.start === start : index === wanted;
        var nearby = index >= windowStart && index < windowStart + 128;
        if (index && !chosen && !nearby) return;
        var range = findRange(pieces, start, end);
        if (!index || chosen) {
          matches.active = range;
          matches.index = index;
          matches.point = { node: pieces[0].node, key: key, run: run, start: start };
        }
        if (nearby) matches.ranges.push(range);
      });
    });
    return matches;
  }

  function clearFindPaint() {
    if (window.CSS && window.CSS.highlights) {
      window.CSS.highlights.delete('tc-find');
      window.CSS.highlights.delete('tc-find-current');
    }
    if (chatFind && chatFind.outline) {
      chatFind.outline.classList.remove('chat-find-fallback');
      chatFind.outline = null;
    }
  }

  function revealFindRange(range) {
    if (!range.getClientRects) return;
    if (state.jumpFrom !== null) interruptTranscriptJump();
    else if (state.scrollAdjusting) finishTranscriptScroll();
    function pan(port) {
      var rect = range.getClientRects()[0];
      if (!rect) return;
      var box = port.getBoundingClientRect();
      var scale = box.width / port.offsetWidth || 1;
      if (rect.left < box.left || rect.right > box.right) {
        port.scrollLeft += (rect.left - box.left - Math.max(0, (box.width - rect.width) / 2)) / scale;
      }
      if (rect.top < box.top || rect.bottom > box.bottom) {
        port.scrollTop += (rect.top - box.top - Math.max(0, (box.height - rect.height) / 2)) / scale;
      }
    }
    var pre = range.startContainer.parentElement.closest('pre');
    if (pre) pan(pre);
    pan(transcriptScroll);
    evaluateScrollPosition();
  }

  function findTextVisible(node) {
    if (!node || node.nodeType !== 3 || !transcriptEl.contains(node)) return false;
    var element = node.parentElement;
    return !!element.closest('.md, .chat-find-output') &&
      !element.closest('button, [hidden], [inert], [aria-hidden="true"], .reasoning, details:not([open])');
  }

  // Focusing a search input can clear a transcript selection in either
  // browser. Keep just its live endpoints, including a backwards range.
  function selectedChatText() {
    var selection = document.getSelection();
    if (!selection || selection.isCollapsed || !findTextVisible(selection.anchorNode) ||
        !findTextVisible(selection.focusNode)) return null;
    return { anchor: selection.anchorNode, start: selection.anchorOffset,
      focus: selection.focusNode, end: selection.focusOffset };
  }

  function refreshChatFind(step, reset, continuity) {
    if (!chatFind) return;
    if (chatFind.owner !== viewportOwner() || overlayContainer()) {
      closeChatFind(false);
      return;
    }
    if (!chatFind.opener.isConnected) chatFind.opener = findBtn;
    var selected = chatFind.selection;
    if (selected && (!findTextVisible(selected.anchor) || !findTextVisible(selected.focus))) chatFind.selection = null;
    var wanted = reset ? 0 : chatFind.index;
    if (step && chatFind.total) wanted = (wanted + step + chatFind.total) % chatFind.total;
    var query = chatFind.composing ? '' : findInput.value.trim();
    var previous = !step && !reset && chatFind.point;
    var matches = findInTranscript(query, wanted, previous, continuity, chatFind.total);
    // A large prepend or trim can move the active match outside the old
    // paint window. Recenter only then, without retaining an offset index.
    if (matches.active && !matches.ranges.includes(matches.active)) {
      matches = findInTranscript(query, matches.index, null, null, matches.total);
    }
    chatFind.point = matches.point;
    chatFind.index = matches.index;
    chatFind.total = matches.total;
    findPrev.disabled = findNext.disabled = !matches.total;
    var count = !query ? '' : !matches.total ? '0' : (matches.index + 1) + '/' + matches.total;
    if (count !== findCount.textContent) {
      findCount.textContent = count;
      findBar.classList.toggle('chat-find-dense', count.length > 5);
      findCount.setAttribute('aria-label', !query ? '' : matches.total ? count.replace('/', ' of ') : 'No matches');
    }
    clearFindPaint();
    if (!matches.active) return;
    if (window.CSS && window.CSS.highlights && window.Highlight) {
      window.CSS.highlights.set('tc-find', new window.Highlight(...matches.ranges));
      window.CSS.highlights.set('tc-find-current', new window.Highlight(matches.active));
    } else {
      chatFind.outline = matches.active.startContainer.parentElement;
      chatFind.outline.classList.add('chat-find-fallback');
    }
    if (step || reset) revealFindRange(matches.active);
  }

  function openChatFind(opener) {
    var owner = viewportOwner();
    if (!owner || findBtn.hidden || overlayContainer() || state.promptComposing) return;
    if (!chatFind) {
      chatFind = { owner: owner, opener: opener, index: 0, total: 0, composing: false, selection: selectedChatText() };
      findBtn.setAttribute('aria-expanded', 'true');
      controlBar.hidden = true;
      findBar.hidden = false;
    }
    findInput.focus({ preventScroll: true });
    if (!chatFind.composing) findInput.select();
  }

  function closeChatFind(restore) {
    if (!chatFind) return;
    var opener = chatFind.opener;
    var active = document.activeElement;
    var returning = restore && (findBar.contains(active) || active === document.body || active === findBtn) &&
      !overlayContainer() && chatFind.owner === viewportOwner();
    var selected = returning && (selectedChatText() || chatFind.selection);
    clearFindPaint();
    chatFind = null;
    findInput = freshDialogInput(findInput);
    findBar.hidden = true;
    controlBar.hidden = false;
    findBtn.setAttribute('aria-expanded', 'false');
    findCount.textContent = '';
    findBar.classList.remove('chat-find-dense');
    findCount.removeAttribute('aria-label');
    findNext.disabled = findPrev.disabled = true;
    if (returning) {
      var target = opener && opener.isConnected && !opener.disabled && !opener.closest('[hidden], [inert]') ? opener : findBtn;
      target.focus({ preventScroll: true });
      if (selected && findTextVisible(selected.anchor) && findTextVisible(selected.focus) &&
          selected.anchor.length >= selected.start && selected.focus.length >= selected.end) {
        document.getSelection().setBaseAndExtent(selected.anchor, selected.start, selected.focus, selected.end);
      }
    }
  }

  function chatFindKey(e) {
    if (overlayContainer() || e.defaultPrevented || e.isComposing || e.keyCode === 229 ||
        state.promptComposing || (chatFind && chatFind.composing) || e.altKey) return false;
    var mod = e.ctrlKey || e.metaKey;
    var key = str(e.key).toLowerCase();
    if (mod && !e.shiftKey && key === 'f' && !findBtn.hidden && viewportOwner()) {
      e.preventDefault();
      openChatFind(dialogReturnFocus(findBtn));
      return true;
    }
    if (!chatFind) return false;
    if (key === 'escape' && !state.draftReview) {
      e.preventDefault();
      closeChatFind(true);
      return true;
    }
    var inQuery = e.target === findInput && !mod;
    if ((mod && key === 'g') || (!mod && key === 'f3') ||
        (inQuery && (key === 'enter' || key === 'arrowdown' || key === 'arrowup'))) {
      e.preventDefault();
      refreshChatFind(e.shiftKey || key === 'arrowup' ? -1 : 1);
      return true;
    }
    return false;
  }

  function bindChatFind() {
    findBtn.addEventListener('mousedown', function (event) {
      // Cancelling pointerdown suppresses the subsequent tap in WebKit.
      if (selectedChatText()) event.preventDefault();
    });
    findBtn.addEventListener('click', function () { openChatFind(findBtn); });
    transcriptEl.addEventListener('pointerdown', function () {
      if (chatFind) chatFind.selection = null;
    });
    findBar.addEventListener('beforeinput', function (event) {
      // A page-level Undo after returning to the draft can target the
      // query and steal focus back to Find. Retire only that undo history.
      if (!chatFind || event.target !== findInput || document.activeElement !== promptInput ||
          (event.inputType !== 'historyUndo' && event.inputType !== 'historyRedo')) return;
      event.preventDefault();
      // WebKit can dispatch a second beforeinput against the prompt for
      // this same command. Block the group, never a fresh keystroke.
      var review = chatFind;
      review.groupedHistory = event.inputType;
      window.setTimeout(function () { review.groupedHistory = null; }, 0);
      var value = findInput.value;
      findInput = freshDialogInput(findInput);
      findInput.value = value;
    });
    findBar.addEventListener('compositionstart', function (event) {
      if (event.target !== findInput || !chatFind) return;
      chatFind.composing = true;
      refreshChatFind();
    });
    findBar.addEventListener('compositionend', function (event) {
      if (event.target !== findInput || !chatFind) return;
      chatFind.composing = false;
      refreshChatFind(0, true);
    });
    findBar.addEventListener('input', function (event) {
      if (event.target === findInput && chatFind && !chatFind.composing && !event.isComposing) refreshChatFind(0, true);
    });
    findPrev.addEventListener('click', function () { refreshChatFind(-1); });
    findNext.addEventListener('click', function () { refreshChatFind(1); });
    findClose.addEventListener('click', function (event) {
      if (!chatFind) return;
      if (plainTap(event)) state.dismissalTap = pendingTap('find', event);
      closeChatFind(true);
      finishDismissal('find', true);
    });
    transcriptEl.addEventListener('toggle', function (event) {
      if (chatFind && transcriptEl.contains(event.target)) refreshChatFind();
    }, true);
  }

  function renderTranscript(previous) {
    resizeTranscript();
    var snap = snapshot();
    var loading = !snap;
    var messages = messagesForActive();
    var sequence = transcriptSequence(snap, messages);
    // A running chat cannot revive a missing result from an older batch.
    var liveBatch = snap && snap.liveToolBatch ? sequence[sequence.length - 1] : null;
    var busy = !!(snap && snap.busy);
    var sig;
    if (loading) {
      sig = 'loading';
    } else {
      try {
        sig = JSON.stringify([
          state.draftKey, busy, !!liveBatch,
          // Empty-state starters have their own held-press and ownership
          // checks. Keep those controls mounted while their state updates.
          messages.length ? [snap.transcriptOwner, snap.workspacePath, snap.pickerCreatedAt, snap.activeTurnId,
            snap.session && [snap.session.id, snap.session.parentId], pendingPermissions().length > 0] : null,
          sequence.map(function (m) {
            return m && [m.id, m.role, reviewField(m, 'sessionId', 'session_id'),
              reviewField(m, 'createdAt', 'created_at'), m.parts];
          }),
        ]);
      } catch (_) {
        sig = String(Date.now());
      }
    }
    if (sig === state.transcriptSig) {
      updateJumpButton();
      return;
    }
    if (chatFind) clearFindPaint();
    var wasPinned = state.pinnedToBottom;
    var prevTop = transcriptScroll.scrollTop;
    var index = transcriptIndex(sequence, snap && snap.session && snap.session.id);
    var continuity = transcriptContinuity(previous, snap, index);
    var saved = liveDisclosures(continuity);
    var current = reusableTranscriptRows(continuity);
    var restored = null;
    var nodes = [];
    if (loading) {
      var wait = el('div', 'transcript-loading');
      wait.appendChild(el('span', 'spinner'));
      wait.appendChild(el('span', '', 'Loading your session…'));
      nodes.push(wait);
    } else if (!messages.length) {
      if (!busy) {
        var nav = deriveNavigation();
        var wsName = baseName(nav.workspacePath) || 'your workspace';
        nodes.push(buildEmptyState(snap, wsName));
      }
    } else {
      messages.forEach(function (msg, msgIndex) {
        if (!msg || typeof msg !== 'object') return;
        var msgKey = 'm' + (msg.id != null ? String(msg.id) : '#' + msgIndex);
        var prior = current.get(msgKey);
        if (prior && !prior.tools) {
          nodes.push(prior.article);
          return;
        }
        var role = str(msg.role, 'assistant').toLowerCase();
        var built = null;
        if (role === 'user') built = buildUserMessage(msg);
        else if (role === 'tool') built = buildToolMessage(msg, msgKey, index.links);
        else if (role === 'system') built = buildSystemMessage(msg, msgKey);
        else built = buildAssistantMessage(msg, msgKey, index.links, msg === liveBatch);
        if (!built) return;
        built.setAttribute('data-msg-key', msgKey);
        built.querySelectorAll('details[data-key]').forEach(function (details) {
          var disclosure = saved.get(details.getAttribute('data-key'));
          if (!disclosure) return;
          details.open = disclosure.open;
          if (disclosure.focused) restored = details.firstElementChild;
        });
        nodes.push(prior && sameToolGroups(prior.article, built) ? prior.article : built);
      });
    }
    if (busy) {
      var typing = continuity && snap.activeTurnId && previous.snapshot.activeTurnId === snap.activeTurnId
        ? transcriptEl.querySelector('.typing-row') : null;
      nodes.push(typing || buildTypingRow());
    }
    var anchor = !wasPinned && continuity && state.view === 'session' && !document.hidden
      ? visibleTranscriptRow(nodes, prevTop) : null;
    state.transcriptViewport = null;
    showTranscriptRows(nodes);
    state.transcriptSig = sig;

    if (state.view === 'session') {
      if (wasPinned) {
        scrollToBottom(false);
      } else {
        transcriptScroll.scrollTop = anchor ? anchor.row.offsetTop - anchor.offset : prevTop;
      }
    }
    if (restored && restored.isConnected && !overlayContainer()) restored.focus({ preventScroll: true });
    if (chatFind) refreshChatFind(0, false, continuity);
    rememberTranscriptViewport();
    updateJumpButton();
  }

  /* =============================================================== composer */

  function autoGrowComposer() {
    var ta = promptInput;
    if (!ta) return;
    ta.style.height = 'auto';
    var next = Math.max(42, Math.min(ta.scrollHeight || 42, 148));
    ta.style.height = next + 'px';
    ta.style.overflowY = (ta.scrollHeight || 0) > 148 ? 'auto' : 'hidden';
  }

  function promptSelection() {
    return {
      start: promptInput.selectionStart, end: promptInput.selectionEnd, direction: promptInput.selectionDirection,
      top: promptInput.scrollTop, left: promptInput.scrollLeft,
    };
  }

  function restorePromptSelection(selection) {
    promptInput.setSelectionRange(selection.start, selection.end, selection.direction);
    promptInput.scrollTop = selection.top;
    promptInput.scrollLeft = selection.left;
  }

  // Assigning .value leaves native undo/redo attached to the old editing
  // session. A later Redo can put the previous chat's text into a new draft.
  // Keep the live node for ordinary edits and polls. Replace it at a real
  // ownership boundary, including a send that leaves a follow-up in place.
  function renewPromptInput(text, keepSelection) {
    var old = promptInput;
    var focused = old === document.activeElement;
    var selection = keepSelection && text === old.value && promptSelection();
    state.homePromptSelection = null;
    cancelSendPress();
    cancelSuggestionPress();
    state.promptComposing = false;
    promptInput = old.cloneNode(false);
    promptInput.value = text;
    promptInput.disabled = !state.draftKey;
    old.replaceWith(promptInput);
    old.value = '';
    autoGrowComposer();
    if (focused && !promptInput.disabled && !overlayContainer() && !pendingPermissions().length) focusComposer();
    if (selection) restorePromptSelection(selection);
    else promptInput.setSelectionRange(text.length, text.length);
  }

  function protectPromptHistory(event) {
    var editingFind = chatFind && (findBar.contains(document.activeElement) ||
      chatFind.groupedHistory === event.inputType);
    if (event.target !== promptInput || (state.view === 'session' && !overlayContainer() && !editingFind) ||
        (event.inputType !== 'historyUndo' && event.inputType !== 'historyRedo')) return false;
    // WebKit can undo edits in the inert composer together with edits in
    // the dialog. Cancelling alone leaves a Redo that duplicates the draft.
    // Some native commands also deliver input without a beforeinput.
    event.preventDefault();
    var previous = promptInput;
    var draft = state.drafts[state.draftKey];
    var selection = state.homePromptSelection;
    renewPromptInput(event.type === 'input' && draft ? draft.text : previous.value, true);
    // This field still belongs to the same draft. Hidden layout cannot
    // restore its scroll position until we return from Home.
    state.homePromptSelection = selection;
    if (chatFind && chatFind.opener === previous) chatFind.opener = promptInput;
    if (state.modelReturnFocus === previous) state.modelReturnFocus = promptInput;
    if (state.variantReturnFocus === previous) state.variantReturnFocus = promptInput;
    if (state.renameReturnFocus === previous) state.renameReturnFocus = promptInput;
    if (state.drawerReturnFocus === previous) state.drawerReturnFocus = promptInput;
    return true;
  }

  function setComposerValue(value, opts) {
    opts = opts || {};
    var text = str(value);
    if (opts.renew || text !== promptInput.value) renewPromptInput(text, opts.keepSelection);
    if (!opts.silent) recordDraftEdit();
    updateComposer();
  }

  function updateComposer() {
    renderDraftNotice();
    var snap = snapshot();
    var busy = !!(snap && snap.busy);
    var live = state.connection === 'live';
    var hasText = promptInput.value.trim().length > 0;
    var sending = state.actionInFlight === 'prompt';
    var cancelling = state.actionInFlight === 'cancel';
    var writable = !!draftKeyFor(snap);
    promptInput.disabled = !writable;
    var sendAllowed = writable && !!pickerTarget(snap) && live && hasText && state.actionInFlight === null;

    sendBtn.hidden = busy;
    sendBtn.disabled = !sendAllowed;
    sendBtn.setAttribute('aria-disabled', sendAllowed ? 'false' : 'true');

    stopBtn.hidden = !busy;
    stopBtn.disabled = !busy || !actionTarget(snap) || !live || state.actionInFlight !== null;
    stopBtn.classList.toggle('is-busy', cancelling);
    stopBtn.setAttribute('aria-busy', cancelling ? 'true' : 'false');
    var stopSpinner = stopBtn.querySelector('.stop-spinner');
    if (stopSpinner) stopSpinner.hidden = !cancelling;

    var statusMsg = '';
    if (sending) statusMsg = 'Sending…';
    else if (busy) statusMsg = 'Working…';
    else if (snap && !writable) statusMsg = 'Open a primary chat to send a prompt.';
    else if (state.authenticated && state.connection === 'offline') statusMsg = 'Offline';
    else if (state.authenticated && state.connection === 'reconnecting') statusMsg = 'Reconnecting…';
    else if (state.authenticated && state.connection === 'connecting') statusMsg = 'Connecting…';
    syncQuestion();
    composerWorking.hidden = !statusMsg || !questionBtn.hidden;
    composerWorkingText.textContent = statusMsg;
    composerHint.hidden = !(live && !busy && !sending && state.actionInFlight === null);
    composerForm.setAttribute('aria-busy', (busy && questionBtn.hidden) || sending ? 'true' : 'false');
    updateJumpButton();
  }

  function updateChrome() {
    updateHeader();
    updateComposer();
    renderHome();
  }

  /* ============================================================== navigation */

  function buildProjectNavItem(project, nav) {
    var li = el('li');
    var btn = el('button', 'nav-item project-item');
    btn.type = 'button';
    var current = !!project.path && project.path === nav.workspacePath;
    btn.classList.toggle('is-current', current);
    btn.dataset.projectPath = project.path;
    btn.dataset.focusKey = 'project:' + project.path;
    if (current) btn.setAttribute('aria-current', 'true');
    btn.title = project.path || project.name;
    btn.appendChild(icon('folder'));
    var main = el('span', 'nav-item-main');
    main.appendChild(el('span', 'nav-item-title', project.name));
    var meta = [];
    if (project.sessionCount != null) meta.push(project.sessionCount + (project.sessionCount === 1 ? ' session' : ' sessions'));
    var rel = formatRelative(project.updatedAt);
    if (rel) meta.push(rel);
    main.appendChild(el('span', 'nav-item-meta', meta.join(' · ') || project.path));
    btn.appendChild(main);
    if (current) btn.appendChild(el('span', 'current-tag', 'Current'));
    btn.addEventListener('click', function () {
      void handleProjectClick(project.path);
    });
    li.appendChild(btn);
    return li;
  }

  function buildSessionNavItem(session, nav) {
    var li = el('li');
    var btn = el('button', 'nav-item session-item');
    btn.type = 'button';
    var current = !!nav.currentSessionId && session.id === nav.currentSessionId;
    btn.classList.toggle('is-current', current);
    btn.dataset.sessionId = session.id;
    btn.dataset.focusKey = 'session:' + session.id;
    if (current) btn.setAttribute('aria-current', 'true');
    btn.title = session.title;
    btn.appendChild(icon(session.parentId ? 'bot' : 'chat'));
    var main = el('span', 'nav-item-main');
    main.appendChild(el('span', 'nav-item-title', session.title));
    var meta = [session.projectName];
    if (session.parentId) meta.push('Subagent');
    var rel = formatRelative(session.updatedAt);
    if (rel) meta.push(rel);
    main.appendChild(el('span', 'nav-item-meta', meta.join(' · ')));
    btn.appendChild(main);
    if (current) btn.appendChild(el('span', 'current-tag', 'Current'));
    btn.addEventListener('click', function () {
      void handleSessionClick(session.id);
    });
    li.appendChild(btn);
    return li;
  }

  function renderNavigation() {
    var snap = snapshot();
    var nav = deriveNavigation();
    var sig;
    try {
      sig = JSON.stringify([
        snap ? str(snap.workspacePath) : '',
        nav.currentSessionId,
        state.view,
        nav.projects.map(function (p) {
          return [p.path, p.name, p.sessionCount, p.updatedAt];
        }),
        nav.sessions.map(function (s) {
          return [s.id, s.title, s.projectName, s.mode, s.updatedAt, s.parentId];
        }),
      ]);
    } catch (_) {
      sig = String(Date.now());
    }
    if (sig === state.navSig) return;
    var focusKey = captureFocusKey(sidebar);
    state.navSig = sig;

    projectsCount.textContent = nav.projects.length ? String(nav.projects.length) : '';
    projectList.replaceChildren();
    if (!nav.projects.length) {
      var emptyLi = el('li');
      emptyLi.appendChild(el('p', 'nav-empty', snap ? 'No projects are shared with this server yet.' : 'Loading projects…'));
      projectList.appendChild(emptyLi);
    } else {
      nav.projects.forEach(function (project) {
        projectList.appendChild(buildProjectNavItem(project, nav));
      });
    }

    var visible = nav.sessions.slice(0, 8);
    sessionList.replaceChildren();
    sessionListEmpty.hidden = !!visible.length;
    if (!visible.length) {
      sessionListEmpty.textContent = snap ? 'No sessions yet. Start one above.' : 'Loading sessions…';
    }
    visible.forEach(function (session) {
      sessionList.appendChild(buildSessionNavItem(session, nav));
    });
    seeAllBtn.hidden = !nav.sessions.length;
    restoreFocusKey(sidebar, focusKey);
  }

  /* ================================================================== home */

  // A first prompt can exist before the host gives the chat an ID. Use
  // this tab's live draft, including edits that storage could not save.
  function homeDraftKey(snap) {
    if (!state.authenticated || state.view !== 'home' || state.actionInFlight ||
        !snap || snap.session || !state.draftKey || state.draftKey !== draftKeyFor(snap)) return null;
    var draft = state.drafts[state.draftKey];
    return draft && draft.text && draft.text === promptInput.value ? state.draftKey : null;
  }

  function cancelHomePress() {
    state.homePressEpoch += 1;
  }

  function renderHome() {
    if (state.view !== 'home') return;
    var snap = snapshot();
    var nav = deriveNavigation();
    var draftKey = homeDraftKey(snap);
    var newOwner = !nav.currentSessionId && snap ? dismissalOwner(snap) : null;
    var revision = state.draftRevision;
    var sig;
    try {
      sig = JSON.stringify([
        nav.workspacePath,
        nav.currentSessionId,
        !!snap,
        draftKey ? revision : null,
        newOwner,
        nav.projects.map(function (p) {
          return [p.path, p.name, p.sessionCount, p.updatedAt];
        }),
        nav.sessions.map(function (s) {
          return [s.id, s.title, s.projectName, s.mode, s.updatedAt, s.parentId];
        }),
      ]);
    } catch (_) {
      sig = String(Date.now());
    }
    if (sig === state.homeSig) return;
    var focusKey = captureFocusKey(homePane);
    state.homeSig = sig;

    var inner = el('div', 'home-inner');

    var head = el('div', 'home-head');
    var copy = el('div', 'home-head-copy');
    copy.appendChild(el('p', 'home-eyebrow', 'Overview'));
    copy.appendChild(el('h2', 'home-title', 'Your workspace'));
    var sub = el('p', 'home-sub');
    sub.appendChild(document.createTextNode('Workspace'));
    if (nav.workspacePath) {
      var wsChip = el('span', 'home-workspace', nav.workspacePath);
      wsChip.title = nav.workspacePath;
      sub.appendChild(wsChip);
    }
    sub.appendChild(
      el('span', '', '· ' + nav.projects.length + (nav.projects.length === 1 ? ' project' : ' projects') + ' · ' + nav.sessions.length + (nav.sessions.length === 1 ? ' session' : ' sessions'))
    );
    copy.appendChild(sub);
    head.appendChild(copy);

    var actions = el('div', 'home-head-actions');
    if (nav.currentSessionId) {
      var resume = el('button', 'button');
      resume.type = 'button';
      resume.appendChild(icon('arrow-left'));
      resume.appendChild(el('span', '', 'Resume session'));
      resume.addEventListener('click', function () {
        setView('session', { focus: true, focusTranscript: true });
      });
      actions.appendChild(resume);
    } else {
      if (draftKey) {
        var back = el('button', 'button button-primary');
        back.type = 'button';
        back.dataset.focusKey = 'home-draft:' + nav.workspacePath;
        back.appendChild(icon('arrow-left'));
        back.appendChild(el('span', '', 'Resume draft'));
        back.addEventListener('click', function (event) {
          if (!back.isConnected || overlayContainer() || pendingPermissions().length ||
              revision !== state.draftRevision || draftKey !== homeDraftKey(snapshot())) return;
          if (plainTap(event)) state.dismissalTap = pendingTap('home-draft', event);
          setView('session', { focusComposer: true });
          finishDismissal('home-draft', true);
        });
        actions.appendChild(back);
      }
      var start = el('button', draftKey ? 'button' : 'button button-primary');
      start.type = 'button';
      start.dataset.focusKey = 'home-new:' + nav.workspacePath;
      // WebKit blurs a focused button during its own mouse press. Retain
      // existing keyboard focus without forcing it onto a new pointer target.
      start.addEventListener('mousedown', function (event) {
        if (event.button === 0 && document.activeElement === start) event.preventDefault();
      });
      start.appendChild(icon('plus'));
      start.appendChild(el('span', '', 'New session'));
      bindTurnControl(start, function () {
        if (!start.isConnected || state.view !== 'home' || !state.authenticated ||
            overlayContainer() || !newOwner || newOwner !== dismissalOwner(snapshot())) return;
        void createNewSession();
      }, true);
      actions.appendChild(start);
    }
    head.appendChild(actions);
    inner.appendChild(head);

    // Projects
    var projectsSection = el('section', 'home-section');
    projectsSection.setAttribute('aria-labelledby', 'homeProjectsTitle');
    var pHead = el('div', 'home-section-head');
    var pTitle = el('h3', '', 'Projects');
    pTitle.id = 'homeProjectsTitle';
    pHead.appendChild(pTitle);
    pHead.appendChild(el('span', 'home-section-count', String(nav.projects.length)));
    projectsSection.appendChild(pHead);
    if (nav.projects.length) {
      var grid = el('div', 'project-grid');
      nav.projects.forEach(function (project) {
        var isCurrent = !!project.path && project.path === nav.workspacePath;
        var card = el('button', 'project-card' + (isCurrent ? ' is-current' : ''));
        card.type = 'button';
        card.dataset.projectPath = project.path;
        card.dataset.focusKey = 'home-project:' + project.path;
        card.title = project.path ? 'Open ' + project.name + ' — ' + project.path : 'Open ' + project.name;
        var cardIcon = el('span', 'project-card-icon');
        cardIcon.appendChild(icon('folder'));
        card.appendChild(cardIcon);
        var main = el('span', 'project-card-main');
        var nameRow = el('span', 'project-card-name');
        nameRow.appendChild(el('span', '', project.name));
        if (isCurrent) nameRow.appendChild(el('span', 'current-tag', 'Current'));
        main.appendChild(nameRow);
        var bits = [];
        bits.push(project.sessionCount + (project.sessionCount === 1 ? ' session' : ' sessions'));
        var rel = formatRelative(project.updatedAt);
        if (rel) bits.push('updated ' + rel);
        main.appendChild(el('span', 'project-card-meta', bits.join(' · ')));
        if (project.path) main.appendChild(el('span', 'project-card-path', project.path));
        card.appendChild(main);
        card.appendChild(icon('chevron-right', 'project-card-arrow'));
        card.addEventListener('click', function () {
          void handleProjectClick(project.path);
        });
        grid.appendChild(card);
      });
      projectsSection.appendChild(grid);
    } else {
      projectsSection.appendChild(el('p', 'home-empty', snap ? 'No projects are available yet. Start a session to create one.' : 'Loading projects…'));
    }
    inner.appendChild(projectsSection);

    // Recent sessions
    var sessionsSection = el('section', 'home-section');
    sessionsSection.setAttribute('aria-labelledby', 'homeSessionsTitle');
    var sHead = el('div', 'home-section-head');
    var sTitle = el('h3', '', 'Recent sessions');
    sTitle.id = 'homeSessionsTitle';
    sHead.appendChild(sTitle);
    sHead.appendChild(el('span', 'home-section-count', String(nav.sessions.length)));
    sessionsSection.appendChild(sHead);
    if (nav.sessions.length) {
      var list = el('div', 'home-session-list');
      nav.sessions.forEach(function (session) {
        var isCurrent = !!nav.currentSessionId && session.id === nav.currentSessionId;
        var row = el('button', 'home-session' + (isCurrent ? ' is-current' : ''));
        row.type = 'button';
        row.dataset.sessionId = session.id;
        row.dataset.focusKey = 'home-session:' + session.id;
        row.title = session.title;
        if (isCurrent) row.setAttribute('aria-current', 'true');
        var iconWrap = el('span', 'home-session-icon');
        iconWrap.appendChild(icon(session.parentId ? 'bot' : 'chat'));
        row.appendChild(iconWrap);
        var main = el('span', 'home-session-main');
        main.appendChild(el('span', 'home-session-title', session.title));
        var metaBits = [session.projectName, modeLabel(session.mode)];
        var rel = formatRelative(session.updatedAt);
        if (rel) metaBits.push(rel);
        main.appendChild(el('span', 'home-session-meta', metaBits.join(' · ')));
        row.appendChild(main);
        var right = el('span', 'home-session-right');
        if (isCurrent) right.appendChild(el('span', 'current-tag', 'Current'));
        row.appendChild(right);
        row.addEventListener('click', function () {
          void handleSessionClick(session.id);
        });
        list.appendChild(row);
      });
      sessionsSection.appendChild(list);
    } else {
      sessionsSection.appendChild(el('p', 'home-empty', snap ? 'No sessions yet. Start a new session to see it here.' : 'Loading sessions…'));
    }
    inner.appendChild(sessionsSection);

    homePane.replaceChildren(inner);
    restoreFocusKey(homePane, focusKey);
  }

  /* ================================================================== views */

  function setView(view, opts) {
    opts = opts || {};
    var next = view === 'home' ? 'home' : 'session';
    var previous = state.view;
    if (next === 'home' && previous === 'session') {
      interruptTranscriptJump();
      state.homePromptSelection = promptSelection();
    }
    state.view = next;
    updateHeader();
    if (previous !== next) rememberTranscriptViewport();
    renderNavigation();
    renderHome();
    updateComposer();
    updateJumpButton();
    if (next === 'session') {
      if (previous === 'home') finishDismissal('home', true);
      state.homeSig = null;
      autoGrowComposer();
      if (state.homePromptSelection) restorePromptSelection(state.homePromptSelection);
      state.homePromptSelection = null;
      if (previous !== 'session' && state.pinnedToBottom) {
        window.requestAnimationFrame(function () {
          scrollToBottom(false);
        });
      }
      if (opts.focusTranscript) focusTranscript();
      if (opts.focusComposer) focusComposer();
    } else {
      homePane.scrollTop = 0;
      if (opts.focus !== false) {
        try {
          homePane.focus({ preventScroll: true });
        } catch (_) {}
      }
    }
    renderBanners();
  }

  function openHome() {
    closeDrawer(false, true);
    setView('home', { focus: true });
  }

  /* ============================================================ drawer & inert */

  function isMobile() {
    try {
      return window.matchMedia('(max-width: 899px)').matches;
    } catch (_) {
      return window.innerWidth < 900;
    }
  }

  function overlayIsOpen() {
    return !permissionOverlay.hidden || !questionOverlay.hidden || !modelOverlay.hidden ||
      !variantOverlay.hidden || !renameOverlay.hidden;
  }

  function syncInert() {
    var mobile = isMobile();
    if (!mobile && state.drawerOpen) {
      state.drawerOpen = false;
      remoteApp.classList.remove('drawer-open');
      drawerScrim.hidden = true;
      menuBtn.setAttribute('aria-expanded', 'false');
    }
    var overlays = overlayIsOpen();
    if (overlays || state.drawerOpen) {
      closeChatFind(false);
      closeDraftReview();
      renderDraftNotice();
    } else updateSuggestions();
    remoteApp.inert = overlays;
    sidebar.inert = mobile && !state.drawerOpen;
    mainEl.inert = mobile && state.drawerOpen && !overlays;
    if (mobile && state.drawerOpen) {
      sidebar.setAttribute('role', 'dialog');
      sidebar.setAttribute('aria-modal', 'true');
    } else {
      sidebar.removeAttribute('role');
      sidebar.removeAttribute('aria-modal');
    }
  }

  function openDrawer() {
    if (!isMobile() || state.drawerOpen || overlayIsOpen()) return;
    state.drawerOpen = true;
    state.drawerReturnFocus = dialogReturnFocus(menuBtn);
    closeDrawerErrorReset();
    drawerScrim.hidden = false;
    remoteApp.classList.add('drawer-open');
    menuBtn.setAttribute('aria-expanded', 'true');
    syncInert();
    renderDrawerError();
    window.requestAnimationFrame(function () {
      if (!state.drawerOpen || sidebar.contains(document.activeElement)) return;
      try {
        drawerCloseBtn.focus({ preventScroll: true });
      } catch (_) {}
    });
  }

  function closeDrawerErrorReset() {
    if (drawerError) {
      drawerError.hidden = true;
      drawerError.textContent = '';
    }
  }

  function closeDrawer(restoreFocus, navigated) {
    if (!state.drawerOpen) {
      if (restoreFocus === undefined) restoreFocus = false;
      return;
    }
    state.drawerOpen = false;
    remoteApp.classList.remove('drawer-open');
    drawerScrim.hidden = true;
    menuBtn.setAttribute('aria-expanded', 'false');
    renderDrawerError();
    syncInert();
    finishDismissal('drawer', restoreFocus !== false || navigated);
    if (restoreFocus === undefined) restoreFocus = true;
    if (restoreFocus) {
      var target = state.drawerReturnFocus || menuBtn;
      state.drawerReturnFocus = null;
      if (target && target.isConnected && !target.closest('[inert]')) {
        try {
          target.focus({ preventScroll: true });
        } catch (_) {}
      } else if (isMobile()) {
        try {
          menuBtn.focus({ preventScroll: true });
        } catch (_) {}
      }
    } else {
      state.drawerReturnFocus = null;
    }
  }

  /* ============================================================== model sheet */

  function clearModelError() {
    modelError.hidden = true;
    modelError.textContent = '';
  }

  function showModelError(message) {
    modelError.textContent = safeErrorText(message, "Couldn't change the model. Please try again.");
    modelError.hidden = false;
  }

  function filteredModels() {
    var snap = snapshot();
    var models = snap && Array.isArray(snap.models) ? snap.models.slice() : [];
    var terms = state.modelQuery.trim().toLowerCase().split(/\s+/).filter(Boolean);
    var filtered = !terms.length
      ? models
      : models.filter(function (m) {
          if (!m || m.id == null) return false;
          var release = modelRelease(m);
          var text = [str(m.id), modelLabelFromId(m.id, m.provider), str(m.provider), providerLabel(m.provider),
            release && release.name, release && release.family].join(' ').toLowerCase();
          return terms.every(function (term) { return text.indexOf(term) >= 0; });
        });
    var current = currentModel();
    // Order groups by first appearance in the server's catalog.
    var groups = [];
    var index = Object.create(null);
    filtered.forEach(function (m) {
      if (!m || m.id == null) return;
      var provider = str(m.provider) || 'other';
      if (!index[provider]) {
        index[provider] = { provider: provider, label: providerLabel(provider), models: [] };
        groups.push(index[provider]);
      }
      index[provider].models.push(m);
    });
    return { groups: groups, currentId: current ? current.id : '', total: models.length };
  }

  function modelPrice(model) {
    var input = pickField(model, 'inputCostPerMtok', 'input_cost_per_mtok');
    var output = pickField(model, 'outputCostPerMtok', 'output_cost_per_mtok');
    var unknown = pickField(model, 'pricingUnknown', 'pricing_unknown');
    if (model.provider === 'opencode' && input === 0 && output === 0) return 'OpenCode key or plan';
    if ((unknown !== undefined && unknown !== false) ||
        (model.pricing_unknown !== undefined && model.pricing_unknown !== false) ||
        (model.input_cost_per_mtok !== undefined && model.input_cost_per_mtok !== input) ||
        (model.output_cost_per_mtok !== undefined && model.output_cost_per_mtok !== output) ||
        !Number.isFinite(input) || !Number.isFinite(output) || input < 0 || output < 0) return 'Price unknown';
    // Only bundled OpenRouter routes have verified zero prices on native
    // hosts. Older gateways can use the same zeros for missing prices.
    if (input === 0 && output === 0) return model.provider === 'openrouter' || unknown === false ? 'Free' : 'Price unknown';
    return '$' + input + ' in / $' + output + ' out per Mtok';
  }

  function modelSecondary(model) {
    var limits = [];
    function limit(camel, snake, label) {
      var n = pickField(model, camel, snake);
      if (Number.isSafeInteger(n) && n > 0) limits.push(formatTokenCount(n) + ' ' + label);
    }
    limit('contextWindow', 'context_window', 'context');
    limit('maxInput', 'max_input', 'input');
    limit('maxOutput', 'max_output', 'output');
    var capabilities = [];
    if (pickField(model, 'supportsThinking', 'supports_thinking') === true) capabilities.push('Reasoning');
    if (pickField(model, 'supportsCaching', 'supports_caching') === true) capabilities.push('Caching');
    var tools = pickField(model, 'supportsTools', 'supports_tools');
    if (tools === true || tools === false) capabilities.push(tools ? 'Tools' : 'No tools');
    return [limits.join(' · '), modelPrice(model), capabilities.join(' · ')].filter(Boolean).join('\n');
  }

  function updateModelDetails(main, model) {
    var name = pickerName(model);
    var labels = [name, name === model.id ? '' : str(model.id), modelSecondary(model)];
    labels.forEach(function (label, index) {
      var field = main.children[index];
      if (field.textContent !== label) field.textContent = label;
      var hidden = !label;
      if (field.hidden !== hidden) field.hidden = hidden;
    });
  }

  function renderModelList() {
    var snap = snapshot();
    if (!snap) return;
    var data = filteredModels();
    var repair = !!snap.modelFallback;
    $('modelFallbackNotice').hidden = !repair;
    $('modelFoot').hidden = repair;
    var busy = state.actionInFlight === 'model';
    var sig;
    try {
      sig = JSON.stringify([
        state.modelQuery,
        state.modelPendingId,
        repair,
        busy,
        data.currentId,
        data.groups.map(function (g) {
          return [g.provider, g.models.map(function (m) { return m.id; })];
        }),
      ]);
    } catch (_) {
      sig = String(Date.now());
    }
    // A poll can change limits, rates or a display name without changing
    // any row identity. Keep the actual buttons and current focus intact.
    if (sig === state.modelListSig) {
      var details = modelList.querySelectorAll('.model-main');
      var index = 0;
      data.groups.forEach(function (group) {
        group.models.forEach(function (model) { updateModelDetails(details[index++], model); });
      });
      return;
    }
    var focused = modelList.contains(document.activeElement) && document.activeElement.dataset.modelId;
    state.modelListSig = sig;
    var counts = Object.create(null);
    snap.models.forEach(function (row) {
      if (row && typeof row.id === 'string') counts[row.id] = (counts[row.id] || 0) + 1;
    });
    var frag = document.createDocumentFragment();
    data.groups.forEach(function (group) {
      var wrap = el('div', 'model-group');
      var heading = el('div', 'model-group-title');
      heading.appendChild(el('span', '', group.label));
      heading.appendChild(el('span', '', '· ' + group.models.length));
      wrap.appendChild(heading);
      group.models.forEach(function (model) {
        var id = String(model.id);
        var canRepair = repair && id === data.currentId;
        var isCurrent = !canRepair && id === data.currentId;
        var pending = busy && state.modelPendingId === id;
        var row = el('button', 'model-row' + (isCurrent ? ' is-current' : canRepair ? ' is-fallback' : ''));
        row.type = 'button';
        row.dataset.modelId = id;
        row.dataset.focusKey = 'model:' + id;
        row.disabled = busy || state.actionInFlight !== null || counts[id] !== 1 ||
          !id || id.trim() !== id || !str(model.provider).trim();
        row.setAttribute('aria-pressed', isCurrent ? 'true' : 'false');
        var iconWrap = el('span', 'model-icon', providerInitials(model.provider));
        iconWrap.setAttribute('aria-hidden', 'true');
        row.appendChild(iconWrap);
        var main = el('span', 'model-main');
        main.appendChild(el('span', 'model-name'));
        main.appendChild(el('span', 'model-route'));
        main.appendChild(el('span', 'model-sub'));
        updateModelDetails(main, model);
        if (canRepair) {
          row.setAttribute('aria-describedby', 'modelFallbackNotice');
          main.appendChild(el('span', 'model-fallback-action', 'Use for this chat'));
        }
        row.appendChild(main);
        if (pending) {
          var sp = el('span', 'spinner');
          sp.setAttribute('aria-hidden', 'true');
          row.appendChild(sp);
        }
        if (!canRepair) row.appendChild(icon('check', 'model-check'));
        row.addEventListener('click', function () {
          if (row.isConnected) void chooseModel(id);
        });
        wrap.appendChild(row);
      });
      frag.appendChild(wrap);
    });
    modelList.replaceChildren(frag);
    if (focused && !state.actionInFlight) focusModelRow(focused);
    modelEmpty.hidden = data.groups.length > 0 || data.total === 0;
    if (data.total === 0) {
      modelEmpty.textContent = 'No models are available from the server.';
      modelEmpty.hidden = false;
    } else if (!data.groups.length) {
      modelEmpty.textContent = 'No models match that search.';
      modelEmpty.hidden = false;
    }
  }

  function dialogReturnFocus(opener) {
    // WebKit can leave focus on the document when a button is tapped.
    var focused = document.activeElement;
    if (findBar.contains(focused)) return opener;
    return focused instanceof HTMLElement && focused !== document.body &&
      focused !== document.documentElement ? focused : opener;
  }

  // Assigning .value alone leaves discarded edits available to Undo/Redo
  // in the next dialog, which may belong to a different chat.
  function freshDialogInput(previous) {
    var next = previous.cloneNode(false);
    next.value = '';
    previous.replaceWith(next);
    previous.value = '';
    return next;
  }

  function openModelSheet() {
    if (state.actionInFlight || !activePickerRoute(snapshot())) return;
    state.modelReturnFocus = dialogReturnFocus(modelChip);
    var search = modelSearch;
    state.modelQuery = '';
    modelSearch.value = '';
    modelSearchClear.hidden = true;
    state.modelListSig = null;
    state.modelPendingId = null;
    clearModelError();
    closeDrawer(false);
    modelOverlay.hidden = false;
    modelChip.setAttribute('aria-expanded', 'true');
    syncInert();
    renderModelList();
    window.requestAnimationFrame(function () {
      // A fast selection can already own focus, including a refused retry.
      if (modelOverlay.hidden || modelSearch !== search || state.modelPendingId !== null ||
          !modelError.hidden || modelOverlay.contains(document.activeElement)) return;
      try {
        modelSearch.focus({ preventScroll: true });
      } catch (_) {}
    });
  }

  function closeModelSheet(restoreFocus) {
    if (modelOverlay.hidden) {
      state.modelPendingId = null;
      return;
    }
    modelOverlay.hidden = true;
    finishDismissal('model', restoreFocus !== false);
    modelChip.setAttribute('aria-expanded', 'false');
    state.modelQuery = '';
    modelSearch = freshDialogInput(modelSearch);
    modelSearchClear.hidden = true;
    state.modelPendingId = null;
    state.modelListSig = null;
    clearModelError();
    syncInert();
    if (restoreFocus !== false) {
      var target = state.modelReturnFocus || modelChip;
      state.modelReturnFocus = null;
      if (target && target.isConnected && !target.closest('[inert]')) {
        try {
          target.focus({ preventScroll: true });
        } catch (_) {}
      } else {
        try {
          modelChip.focus({ preventScroll: true });
        } catch (_) {}
      }
    } else {
      state.modelReturnFocus = null;
    }
  }

  function focusModelRow(id) {
    var rows = modelList.querySelectorAll('.model-row');
    for (var i = 0; i < rows.length; i++) {
      if (rows[i].dataset.modelId === id && !rows[i].disabled) {
        try {
          rows[i].focus({ preventScroll: true });
          var action = rows[i].querySelector('.model-fallback-action');
          if (action) action.scrollIntoView({ block: 'nearest' });
        } catch (_) {}
        return;
      }
    }
    try {
      modelSheet.focus({ preventScroll: true });
    } catch (_) {}
  }

  /* ============================================================ variant sheet */

  function clearVariantError() {
    variantError.hidden = true;
    variantError.textContent = '';
  }

  function showVariantError(message) {
    variantError.textContent = safeErrorText(message, "Couldn't change the reasoning effort. Please try again.");
    variantError.hidden = false;
  }

  function renderVariantList() {
    var snap = snapshot();
    if (!snap) return;
    var options = effortOptions(snap);
    var current = currentEffortId(snap);
    var busy = state.actionInFlight === 'variant';
    var model = currentModel();
    var description = 'How much thinking ' + (model ? pickerName(model) : 'the model') + ' does before it answers.';
    if (variantDesc.textContent !== description) variantDesc.textContent = description;
    var sig;
    try {
      sig = JSON.stringify([current, state.variantPendingId, busy, options]);
    } catch (_) {
      sig = String(Date.now());
    }
    if (sig === state.variantListSig) return;
    state.variantListSig = sig;
    var frag = document.createDocumentFragment();
    options.forEach(function (option) {
      var isCurrent = String(option.id).toLowerCase() === current.toLowerCase();
      var pending = busy && state.variantPendingId === option.id;
      var row = el('button', 'variant-row' + (isCurrent ? ' is-current' : ''));
      row.type = 'button';
      row.dataset.effortId = option.id;
      row.dataset.focusKey = 'effort:' + option.id;
      row.disabled = busy || state.actionInFlight !== null;
      row.setAttribute('aria-pressed', isCurrent ? 'true' : 'false');
      row.appendChild(el('span', 'variant-radio'));
      var main = el('span', 'variant-main');
      main.appendChild(el('span', 'variant-name', option.label));
      if (option.hint) main.appendChild(el('span', 'variant-hint', option.hint));
      row.appendChild(main);
      if (pending) {
        var sp = el('span', 'spinner');
        sp.setAttribute('aria-hidden', 'true');
        row.appendChild(sp);
      }
      row.appendChild(icon('check', 'variant-check'));
      row.addEventListener('click', function () {
        if (row.isConnected) void chooseVariant(option.id);
      });
      frag.appendChild(row);
    });
    variantList.replaceChildren(frag);
  }

  function openVariantSheet() {
    var snap = snapshot();
    if (state.actionInFlight || !snap || snap.reasoningVariants.length <= 1 ||
        !pickerVariants(snap, activePickerRoute(snap))) return;
    state.variantReturnFocus = dialogReturnFocus(variantChip);
    state.variantListSig = null;
    state.variantPendingId = null;
    clearVariantError();
    closeDrawer(false);
    variantOverlay.hidden = false;
    variantChip.setAttribute('aria-expanded', 'true');
    syncInert();
    renderVariantList();
    window.requestAnimationFrame(function () {
      if (variantOverlay.hidden || state.variantPendingId !== null || !variantError.hidden ||
          variantOverlay.contains(document.activeElement)) return;
      var current = currentEffortId(snapshot());
      var rows = variantList.querySelectorAll('.variant-row');
      var target = null;
      for (var i = 0; i < rows.length; i++) {
        if (rows[i].dataset.effortId === current) target = rows[i];
      }
      try {
        (target || variantList.querySelector('.variant-row') || variantSheet).focus({ preventScroll: true });
      } catch (_) {}
    });
  }

  function closeVariantSheet(restoreFocus) {
    if (variantOverlay.hidden) {
      state.variantPendingId = null;
      return;
    }
    variantOverlay.hidden = true;
    finishDismissal('variant', restoreFocus !== false);
    variantChip.setAttribute('aria-expanded', 'false');
    state.variantPendingId = null;
    state.variantListSig = null;
    clearVariantError();
    syncInert();
    if (restoreFocus !== false) {
      var target = state.variantReturnFocus || variantChip;
      state.variantReturnFocus = null;
      if (target && target.isConnected && !target.closest('[inert]')) {
        try {
          target.focus({ preventScroll: true });
        } catch (_) {}
      } else {
        try {
          variantChip.focus({ preventScroll: true });
        } catch (_) {}
      }
    } else {
      state.variantReturnFocus = null;
    }
  }

  function focusVariantRow(id) {
    var rows = variantList.querySelectorAll('.variant-row');
    for (var i = 0; i < rows.length; i++) {
      if (rows[i].dataset.effortId === id && !rows[i].disabled) {
        try {
          rows[i].focus({ preventScroll: true });
        } catch (_) {}
        return;
      }
    }
    try {
      variantSheet.focus({ preventScroll: true });
    } catch (_) {}
  }

  /* ============================================================= rename dialog */

  function showRenameError(message) {
    renameError.textContent = safeErrorText(message, "Couldn't rename the session. Please try again.");
    renameError.hidden = false;
  }

  function clearRenameError() {
    renameError.hidden = true;
    renameError.textContent = '';
  }

  function renameTarget(snap) {
    if (!pickerTarget(snap) || !snap.session || pendingPermissions().length) return null;
    return { workspace: snap.workspacePath, session_id: String(snap.session.id), title: snap.session.title };
  }

  function ownsRenameDialog() {
    var current = renameTarget(snapshot());
    var opened = state.renameTarget;
    return current && opened && current.workspace === opened.workspace &&
      current.session_id === opened.session_id && current.title === opened.title;
  }

  function openRenameDialog() {
    var target = renameTarget(snapshot());
    if (!target || !canMutate() || overlayIsOpen()) return;
    state.renameTarget = target;
    state.renameReturnFocus = dialogReturnFocus(renameBtn);
    renameInput.value = target.title;
    var initialTitle = renameInput.value;
    clearRenameError();
    renameOverlay.hidden = false;
    syncRenamePending();
    syncInert();
    window.requestAnimationFrame(function () {
      if (state.renameTarget !== target || renameOverlay.hidden || state.renameComposing ||
          renameInput.value !== initialTitle || renameOverlay.contains(document.activeElement)) return;
      try {
        renameInput.focus({ preventScroll: true });
        renameInput.select();
      } catch (_) {}
    });
  }

  function closeRenameDialog(restoreFocus, force) {
    if (renameOverlay.hidden) return;
    if (!force && state.actionInFlight === 'rename') return;
    renameOverlay.hidden = true;
    finishDismissal('rename', restoreFocus !== false);
    state.renameTarget = null;
    state.renameComposing = false;
    renameInput = freshDialogInput(renameInput);
    clearRenameError();
    syncInert();
    if (restoreFocus !== false) {
      var target = state.renameReturnFocus || renameBtn;
      state.renameReturnFocus = null;
      if (target && target.isConnected && !target.closest('[inert]') && !target.hidden) {
        try {
          target.focus({ preventScroll: true });
        } catch (_) {}
      } else if (!renameBtn.hidden && !renameBtn.disabled) {
        try {
          renameBtn.focus({ preventScroll: true });
        } catch (_) {}
      }
    } else {
      state.renameReturnFocus = null;
    }
  }

  function syncRenamePending() {
    if (renameOverlay.hidden) return;
    var busy = state.actionInFlight === 'rename';
    renameSaveBtn.disabled = busy;
    renameCancelBtn.disabled = busy;
    renameCloseBtn.disabled = busy;
    renameInput.disabled = busy;
    var sp = renameSaveBtn.querySelector('.btn-spinner');
    if (sp) sp.hidden = !busy;
    renameSaveBtn.setAttribute('aria-busy', busy ? 'true' : 'false');
  }

  /* ============================================================ permission UI */

  var PERMISSION_DEFAULT_FOOT = 'Allow once runs this action now. Always allow remembers this target for the project. Nothing runs until you choose.';

  function resetPermissionState() {
    state.permission = {
      open: false,
      requestId: null,
      submitting: false,
      awaiting: false,
      chosen: null,
      error: null,
      previousFocus: null,
    };
  }

  function syncPermissionButtons() {
    var p = state.permission;
    var busy = p.submitting || p.awaiting;
    var review = sessionReview(pendingPermissions()[0]);
    permButtons.forEach(function (btn) {
      var chosen = p.chosen === btn.dataset.decision;
      btn.disabled = busy || !!(btn === permAllowBtn && review && (review.missingPreview || review.desktopOnly));
      btn.classList.toggle('is-busy', busy && chosen);
      btn.setAttribute('aria-busy', busy && chosen ? 'true' : 'false');
      var sp = btn.querySelector('.btn-spinner');
      if (sp) sp.hidden = !(busy && chosen);
    });
    permissionError.hidden = !p.error;
    permissionError.textContent = p.error || '';
    if (p.error) permissionFoot.textContent = 'Nothing has run yet. Choose again, or deny the request.';
    else if (p.submitting) permissionFoot.textContent = 'Sending your decision…';
    else if (p.awaiting) permissionFoot.textContent = 'Decision sent. Waiting for TruongCode to continue…';
    else if (review && review.desktopOnly) permissionFoot.textContent = 'Approval requires the desktop app.';
    else if (permAlwaysBtn.hidden) permissionFoot.textContent = 'This request needs a one-time decision.';
    else permissionFoot.textContent = PERMISSION_DEFAULT_FOOT;
  }

  function closePermission() {
    var overlayWasOpen = !permissionOverlay.hidden;
    var previous = state.permission.previousFocus;
    permissionOverlay.hidden = true;
    resetPermissionState();
    permissionError.hidden = true;
    permissionError.textContent = '';
    syncInert();
    if (!overlayWasOpen) return;
    if (previous && previous.isConnected && !previous.closest('[inert]') && !previous.closest('[hidden]')) {
      try {
        previous.focus({ preventScroll: true });
      } catch (_) {}
    } else if (state.authenticated) {
      focusComposer();
    }
  }

  function chatHandoff(req) {
    return req && req.action === 'subagent' && str(req.target).replace(/\\/g, '/').startsWith('session://');
  }

  var SESSION_REVIEWS = {
    rename: {
      title: 'Review chat rename',
      label: 'Chat rename',
      description: 'Check the chat ID and both titles. Allow once approves only this title change.',
      missing: 'Rename details are missing.',
    },
    worktree_list: {
      title: 'Review worktree list',
      label: 'List worktrees',
      description: 'Allow once shares the listed worktree names, branches, commit IDs and status with the agent.',
      missing: 'Worktree details are missing.',
    },
    worktree_create: {
      title: 'Review worktree creation',
      label: 'Create worktree',
      description: 'Check the repository, name, branch, destination and base commit. Allow once creates one worktree. ' +
        'Your chat stays here. No hooks or startup scripts run.',
      missing: 'Worktree details are missing.',
    },
    worktree_remove: {
      title: 'Review worktree removal',
      label: 'Remove worktree',
      description: 'Allow once removes this clean checkout. The branch and commits stay. This cannot be undone.',
      missing: 'Worktree details are missing or do not match the removal request.',
    },
  };

  // Destructive approvals need the host's entire review, including the exact
  // branch, checkout and revision. Recheck on both display and submission.
  function completeRemoval(target, description) {
    var name = str(target).replace(/\\/g, '/').slice('session://worktree_remove/'.length);
    if (!/^[a-zA-Z0-9][a-zA-Z0-9._-]{0,63}$/.test(name) ||
        name.includes('..') || /(?:\.|\.lock)$/i.test(name)) return false;
    if (/[\x00-\x09\x0b-\x1f\x7f-\x9f\u061c\u200e\u200f\u2028-\u202e\u2066-\u2069]/.test(description)) return false;
    var lines = description.split('\n');
    return lines.length === 7 &&
      /^Workspace (?:[A-Za-z]:)?\//.test(lines[0]) &&
      lines[1] === 'Remove managed worktree ' + name &&
      /^Repository (?:[A-Za-z]:)?\//.test(lines[2]) &&
      lines[3] === 'Branch truongcode/' + name &&
      /^Destination (?:[A-Za-z]:)?\//.test(lines[4]) && lines[4].endsWith('/' + name) &&
      /^Commit [0-9a-f]{40}(?:[0-9a-f]{24})?$/.test(lines[5]) &&
      lines[6] === 'Only this clean checkout will be removed. The branch and commits will be kept. This cannot be undone.';
  }

  function sessionReview(req) {
    if (!chatHandoff(req)) return null;
    var operation = str(req.target).replace(/\\/g, '/').split('/', 3)[2];
    if (operation === 'move') return {
      title: 'Review chat move on desktop',
      label: 'Move chat',
      description: 'Only the desktop app can check drafts and queued prompts. Review the move there or deny it here.',
      desktopOnly: true,
    };
    if (!Object.prototype.hasOwnProperty.call(SESSION_REVIEWS, operation)) return null;
    var copy = SESSION_REVIEWS[operation];
    var missingPreview = typeof req.description !== 'string' || !req.description.trim() ||
      (operation === 'worktree_remove' && !completeRemoval(req.target, req.description));
    return {
      title: copy.title,
      label: copy.label,
      description: missingPreview ? copy.missing + ' Deny the request and ask the agent to try again.' : copy.description,
      missingPreview: missingPreview,
    };
  }

  // A pending request may survive a desktop chat switch. Review it again in
  // its new context before accepting a tap or applying an outstanding reply.
  function reviewContext(req) {
    if (!sessionReview(req)) return null;
    var snap = snapshot();
    return JSON.stringify([snap.workspacePath, snap.session && snap.session.id,
      pickField(req, 'sessionId', 'session_id'), req.target, req.description]);
  }

  function requiresOneTimeConsent(req) {
    return chatHandoff(req) || (req.action === 'read' && str(req.target).replace(/\\/g, '/').startsWith('history://calls/'));
  }

  function renderPermission() {
    var pending = pendingPermissions();
    if (!state.authenticated || !pending.length) {
      if (!permissionOverlay.hidden || state.permission.open) closePermission();
      return;
    }
    var req = pending[0];
    var reqId = req.id != null ? String(req.id) : '';
    var context = reviewContext(req);
    var isNew = !state.permission.open || state.permission.requestId !== reqId || state.permission.context !== context;
    if (isNew) {
      var prevFocus = document.activeElement && remoteApp.contains(document.activeElement) ? document.activeElement : null;
      closeDrawer(false);
      closeModelSheet(false);
      closeVariantSheet(false);
      closeRenameDialog(false, true);
      state.permission = {
        open: true,
        requestId: reqId,
        context: context,
        submitting: false,
        awaiting: false,
        chosen: null,
        error: null,
        previousFocus: prevFocus,
      };
      permissionOverlay.hidden = false;
      syncInert();
    }
    permAlwaysBtn.hidden = requiresOneTimeConsent(req);
    var review = sessionReview(req);
    permissionTitle.textContent = review ? review.title : defaultPermissionTitle;
    permissionDesc.textContent = review ? review.description : defaultPermissionDesc;
    permissionAction.textContent = review ? review.label : chatHandoff(req) ? 'Chat handoff' : actionLabel(req.action);
    var target = str(req.target);
    permissionTarget.textContent = target || '(not specified)';
    permissionTarget.title = target;
    var detail = str(pick(req, 'description', 'detail', 'reason'));
    permissionDescRow.hidden = !detail;
    permissionDetail.style.whiteSpace = 'pre-wrap';
    permissionDetail.style.unicodeBidi = 'plaintext';
    permissionDetail.textContent = detail;
    permissionDialog.setAttribute('aria-describedby', chatHandoff(req) && detail.trim() ?
      'permissionDesc permissionDetail' : 'permissionDesc');
    if (pending.length > 1) {
      permissionQueue.hidden = false;
      permissionQueue.textContent = '1 of ' + pending.length;
    } else {
      permissionQueue.hidden = true;
      permissionQueue.textContent = '';
    }
    syncPermissionButtons();
    if (isNew) {
      announce('Permission required: ' + permissionAction.textContent + (target ? ' — ' + target : ''));
      permissionDialog.scrollTop = 0;
      // A queued handoff must never inherit focus from the previous Allow button.
      if (chatHandoff(req)) {
        permissionDialog.focus({ preventScroll: true });
      } else {
        window.requestAnimationFrame(function () {
          if (!permissionOverlay.hidden && state.permission.requestId === reqId) {
            permAllowBtn.focus({ preventScroll: true });
          }
        });
      }
    }
  }

  /* ====================================================== agent questions */

  // Keep the actual fields while this exact request is open, even during
  // polls. Detach them on dismissal and discard every copy on owner loss.
  function questionRow(prompt, index, saved) {
    var field = el('fieldset');
    var legend = el('legend');
    var number = 'Question ' + (index + 1);
    if (prompt.header) number += ' · ' + prompt.header;
    legend.appendChild(el('span', 'question-note', number));
    var body = el('span', '', prompt.question);
    body.dir = 'auto';
    legend.appendChild(body);
    field.appendChild(legend);
    if (prompt.multiple && prompt.options.length) {
      field.appendChild(el('span', 'question-note', 'Choose all that apply.'));
    }
    function choice(label, description, checked) {
      var wrapper = el('label', 'question-option');
      var input = el('input');
      input.type = prompt.multiple ? 'checkbox' : 'radio';
      input.name = 'question-option-' + index;
      input.checked = checked;
      var text = el('span', '', label);
      text.dir = 'auto';
      if (description) text.appendChild(el('span', 'question-note', description)).dir = 'auto';
      wrapper.append(input, text);
      field.appendChild(wrapper);
      return input;
    }
    var options = prompt.options.map(function (option, i) {
      return choice(option.label, option.description, saved.selected.indexOf(i) !== -1);
    });
    var other = null;
    var custom = null;
    if (prompt.custom !== false) {
      if (options.length) other = choice('Write an answer', '', saved.other);
      custom = el('textarea', 'question-text');
      custom.dir = 'auto';
      custom.rows = 3;
      custom.spellcheck = false;
      custom.autocomplete = 'off';
      custom.setAttribute('aria-label', 'Your answer to question ' + (index + 1));
      custom.placeholder = 'Your answer (up to 500 characters)';
      custom.hidden = !!other && !other.checked;
      custom.value = saved.custom;
      field.appendChild(custom);
      field.addEventListener('change', function () {
        if (other) custom.hidden = !other.checked;
      });
    }
    questionFields.appendChild(field);
    return { options: options, other: other, custom: custom };
  }

  function readQuestionRow(row) {
    var selected = [];
    row.options.forEach(function (input, i) { if (input.checked) selected.push(i); });
    return {
      selected: selected,
      other: !!row.custom && (!row.other || row.other.checked),
      custom: row.custom ? row.custom.value : '',
    };
  }

  function clearInvalidAnswer() {
    var field = questionFields.querySelector('[aria-invalid]');
    if (!field) return;
    field.removeAttribute('aria-invalid');
    field.removeAttribute('aria-describedby');
    questionConfirm.after(questionError);
  }

  function questionAnswers(review) {
    clearInvalidAnswer();
    var answers = [];
    for (var i = 0; i < review.rows.length; i++) {
      var row = review.rows[i];
      var draft = readQuestionRow(row);
      var answer = { selected: draft.selected };
      if (draft.other && draft.custom.trim()) answer.custom = draft.custom.trim();
      var invalid = draft.other && (!validQuestionControls(draft.custom) ||
        (answer.custom && !questionText(answer.custom, 500, true)));
      if (invalid || (!draft.selected.length && !answer.custom)) {
        var field = draft.other ? row.custom : row.options[0];
        field.setAttribute('aria-invalid', 'true');
        field.setAttribute('aria-describedby', questionError.id);
        (field.closest('label') || field).after(questionError);
        review.error = 'Question ' + (i + 1) + (invalid
          ? ' accepts up to 500 characters without hidden formatting.'
          : ' needs an answer.');
        syncQuestionControls();
        field.focus();
        return null;
      }
      answers.push(answer);
    }
    return answers;
  }

  function syncQuestionControls() {
    var review = questionReview;
    if (!review || questionOverlay.hidden) return;
    var skipping = review.skipping;
    var submitting = state.actionInFlight === 'question';
    var waiting = connectionIssueMessage() || (questionAwaitingRefresh && !submitting ? 'Checking this question…' : '');
    var message = waiting || review.error || '';
    if (questionError.textContent !== message) questionError.textContent = message;
    questionError.hidden = !message;
    questionFields.hidden = questionSubmit.hidden = questionSkip.hidden = skipping;
    questionConfirm.hidden = questionBack.hidden = questionSkipConfirm.hidden = !skipping;
    questionFields.inert = submitting;
    questionCloseBtn.disabled = questionSkip.disabled = questionBack.disabled = submitting;
    questionSubmit.disabled = questionSkipConfirm.disabled = !!waiting || !canMutate() || review.composing;
    questionSheet.setAttribute('aria-busy', submitting ? 'true' : 'false');
    var title = skipping
      ? (review.ticket.request.questions.length === 1 ? 'Skip this question?' : 'Skip all questions?')
      : questionBtn.textContent;
    if ($('questionTitle').textContent !== title) $('questionTitle').textContent = title;
  }

  function closeQuestion(restoreFocus, deliberate) {
    if (questionOverlay.hidden) return;
    questionOverlay.hidden = true;
    questionBtn.setAttribute('aria-expanded', 'false');
    clearInvalidAnswer();
    questionFields.replaceChildren();
    questionError.textContent = '';
    if (questionReview) {
      questionReview.saved = questionReview.rows.map(readQuestionRow);
      questionReview.rows = null;
      questionReview.composing = false;
      questionReview.skipping = false;
    }
    syncInert();
    if (deliberate !== undefined) finishDismissal('question', deliberate);
    if (restoreFocus && !overlayContainer()) {
      if (!questionBtn.hidden && !questionBtn.disabled) questionBtn.focus({ preventScroll: true });
      else focusTranscript();
    }
  }

  function syncQuestion() {
    var ticket = state.authenticated && state.data && state.data.question;
    if (questionReview && (!ticket || ticket.owner !== questionReview.ticket.owner)) {
      var focused = !questionOverlay.hidden || questionBtn === document.activeElement;
      cancelQuestionPress();
      questionReview = null;
      closeQuestion(false, false);
      if (focused && !overlayContainer() && state.view === 'session') focusTranscript();
    }
    if (ticket && !questionReview) {
      questionReview = { ticket: ticket, saved: [], skipping: false, composing: false };
      var multiple = ticket.request.questions.length > 1;
      questionBtn.textContent = multiple ? 'Answer questions' : 'Answer question';
      questionSubmit.textContent = multiple ? 'Send answers' : 'Send answer';
      questionSkipConfirm.textContent = multiple ? 'Skip questions' : 'Skip question';
    }
    questionBtn.hidden = !ticket || state.view !== 'session';
    questionBtn.disabled = !canMutate() || questionAwaitingRefresh;
    syncQuestionControls();
  }

  function openQuestion(review) {
    if (overlayContainer() || !canMutate() || questionAwaitingRefresh) return;
    review.rows = review.ticket.request.questions.map(function (prompt, i) {
      return questionRow(prompt, i, review.saved[i] || { selected: [], other: false, custom: '' });
    });
    review.saved = [];
    questionOverlay.hidden = false;
    questionBtn.setAttribute('aria-expanded', 'true');
    syncQuestionControls();
    syncInert();
    questionBody.scrollTop = 0;
    questionSheet.focus({ preventScroll: true });
  }

  async function sendQuestion(review) {
    if (!canMutate() || questionAwaitingRefresh || !state.data.question ||
        review.ticket.owner !== state.data.question.owner || pendingPermissions().length) return;
    var ticket = review.ticket;
    var skipping = review.skipping;
    var body = {
      target: ticket.target, questionId: ticket.request.id, createdAt: ticket.request.created_at,
      action: skipping ? 'skip' : 'answer',
    };
    if (!skipping) {
      body.answers = questionAnswers(review);
      if (!body.answers) return;
    }
    // On a missing receipt, wait for a fresh poll to confirm the same
    // request before enabling retry. Never replay a reply automatically.
    questionAwaitingRefresh = true;
    review.error = '';
    var completed = false;
    await performAction('question', '/api/question', body, {
      silent: true,
      onState: function (data) {
        var receipt = data.questionResult;
        if (review !== questionReview || !hasOnlyFields(receipt, ['id', 'status']) ||
            receipt.id !== ticket.request.id || receipt.status !== (skipping ? 'skipped' : 'answered') ||
            (data.pendingQuestion && data.pendingQuestion.id === ticket.request.id)) return;
        completed = true;
        questionReview = null;
        closeQuestion(false);
        applyState(data);
        finishDismissal('question', true);
      },
    });
    if (completed) {
      if (!overlayContainer() && state.view === 'session') focusTranscript();
      announce(skipping ? 'Questions skipped.' : 'Answers sent.');
    } else if (review === questionReview) {
      // The transport or host error may contain submitted text.
      review.error = 'Couldn’t confirm your reply. Check the question and try again.';
      syncQuestionControls();
      questionError.focus();
    }
  }

  function cancelQuestionPress() {
    if (questionPress) questionPress = { cancelled: true };
  }

  function bindQuestionUi() {
    function bind(button, activate) {
      function remember() {
        questionPress = { button: button, review: questionReview };
      }
      button.addEventListener('pointerdown', remember);
      button.addEventListener('pointercancel', cancelQuestionPress);
      button.addEventListener('keydown', function (event) {
        if (event.key !== 'Enter' && event.key !== ' ') return;
        if (event.repeat || event.isComposing || event.keyCode === 229) event.preventDefault();
        else remember();
      });
      button.addEventListener('click', function (event) {
        var press = questionPress;
        questionPress = null;
        var review = questionReview;
        if (!review || review.composing || document.hidden || state.view !== 'session' ||
            button.disabled || button.closest('[hidden]') ||
            (event.detail > 1 && (button === questionSubmit || button === questionSkipConfirm)) ||
            (press && (press.cancelled || press.button !== button || press.review !== review))) return;
        if (button !== questionBtn && overlayContainer().root !== questionSheet) return;
        activate(review);
        if (plainTap(event) && !questionOverlay.hidden) review.tap = pendingTap('question', event);
      });
    }
    function confirmSkip(review) {
      clearInvalidAnswer();
      review.skipping = !review.skipping;
      review.error = '';
      syncQuestionControls();
      questionBody.scrollTop = 0;
      questionSheet.focus({ preventScroll: true });
    }
    bind(questionBtn, openQuestion);
    bind(questionCloseBtn, function () { closeQuestion(true, true); });
    bind(questionSubmit, sendQuestion);
    bind(questionSkip, confirmSkip);
    bind(questionBack, confirmSkip);
    bind(questionSkipConfirm, sendQuestion);
    questionOverlay.addEventListener('click', function (event) {
      if (event.target === questionOverlay && !questionCloseBtn.disabled && questionReview &&
          !questionReview.composing) closeQuestion(true, true);
    });
    questionFields.addEventListener('input', function () {
      cancelQuestionPress();
      if (questionReview && questionReview.error) {
        clearInvalidAnswer();
        questionReview.error = '';
        syncQuestionControls();
      }
    });
    ['compositionstart', 'compositionend'].forEach(function (name) {
      questionFields.addEventListener(name, function () {
        cancelQuestionPress();
        if (!questionReview) return;
        questionReview.composing = name === 'compositionstart';
        syncQuestionControls();
      });
    });
    questionBody.addEventListener('focusin', function (event) {
      if (event.target !== questionBody && event.target.scrollIntoView) {
        event.target.scrollIntoView({ block: 'nearest' });
      }
    });
  }

  function syncPendingUi() {
    syncRenamePending();
    if (!modelOverlay.hidden) renderModelList();
    if (!variantOverlay.hidden) renderVariantList();
    syncPermissionButtons();
  }

  /* ============================================================== API actions */

  function refreshActionUi() {
    updateHeader();
    updateComposer();
    syncPendingUi();
    renderHome();
  }

  async function performAction(name, path, body, opts) {
    opts = opts || {};
    if (state.actionInFlight) return { ok: false, skipped: true };
    state.actionInFlight = name;
    state.epoch += 1;
    if (!opts.keepError) clearActionError();
    refreshActionUi();
    try {
      var data = await request(path, { method: 'POST', body: body || {} });
      if (!isStatePayload(data)) throw new ApiError('bad', 'The server returned an unexpected response.', 0);
      state.pollFailures = 0;
      if (state.connection !== 'live') setConnection('live');
      if (typeof opts.onState === 'function') opts.onState(data);
      else applyState(data);
      return { ok: true, data: data };
    } catch (err) {
      if (err && err.kind === 'unauthorized') {
        handleUnauthorized();
        return { ok: false, error: err };
      }
      if (err && (err.kind === 'network' || err.kind === 'timeout')) registerNetworkFailure(false);
      var message = err && err.message ? err.message : opts.fallback || 'Something went wrong. Please try again.';
      if (!opts.silent) {
        setActionError(opts.prefix ? opts.prefix + ' ' + message : message, opts.fallback || 'Something went wrong. Please try again.');
      }
      return { ok: false, error: err };
    } finally {
      state.actionInFlight = null;
      refreshActionUi();
      if (state.authenticated) queueRefresh();
    }
  }

  async function handleSessionClick(sessionId) {
    if (!sessionId || state.actionInFlight) return;
    var issue = connectionIssueMessage();
    if (issue) {
      setActionError(issue);
      return;
    }
    var wasDrawer = state.drawerOpen;
    var res = await performAction('open-session', '/api/session/open', { sessionId: sessionId }, { prefix: 'Couldn’t open that session.' });
    if (res.ok) {
      closeDrawer(false, true);
      setView('session', { focusTranscript: wasDrawer || state.view === 'home' });
      if (wasDrawer || isMobile()) focusTranscript();
      updateHeader();
    }
  }

  async function handleProjectClick(path) {
    if (!path || state.actionInFlight) return;
    var issue = connectionIssueMessage();
    if (issue) {
      setActionError(issue);
      return;
    }
    var wasDrawer = state.drawerOpen;
    var res = await performAction('open-project', '/api/project/open', { path: path }, { prefix: 'Couldn’t open that project.' });
    if (res.ok) {
      closeDrawer(false, true);
      setView('session', { focusTranscript: true });
      if (wasDrawer || isMobile()) focusTranscript();
    }
  }

  async function createNewSession() {
    var target = actionTarget(snapshot());
    if (!target || state.actionInFlight || overlayIsOpen() || pendingPermissions().length) return;
    var issue = connectionIssueMessage();
    if (issue) {
      setActionError(issue);
      return;
    }
    var wasDrawer = state.drawerOpen;
    var res = await performAction('new-session', '/api/session/new', { target: target }, { prefix: 'Couldn’t start a new session.' });
    if (res.ok && !overlayIsOpen()) {
      // A desktop switch can win the race after creation. Only move
      // keyboard focus if the confirmed thread is still displayed.
      var current = chatTarget(snapshot());
      if (!current || current.workspace !== target.chat.workspace ||
          !current.session_id || current.session_id !== res.data.createdSessionId) return;
      closeDrawer(false, true);
      setView('session', { focusComposer: true });
      if (wasDrawer) focusComposer();
      announce('New session started.');
    }
  }

  async function setMode(mode) {
    var snap = snapshot();
    var target = actionTarget(snap);
    if (!target || state.actionInFlight || snap.mode === mode) return;
    if (mode === 'build' && target.turn !== null) return;
    var issue = connectionIssueMessage();
    if (issue) {
      setActionError(issue);
      return;
    }
    var res = await performAction('mode', '/api/mode', { mode: mode, target: target }, { prefix: 'Couldn’t switch mode.' });
    if (res.ok && stillDisplayed(target) && snapshot().mode === mode) announce('Mode set to ' + modeLabel(mode) + '.');
  }

  // A poll can replace the desktop chat while a sheet is open or a
  // request is pending. Never send a selection to the replacement chat.
  function pickerTarget(snap) {
    return snap && !snap.busy ? chatTarget(snap) : null;
  }

  function chatTarget(snap) {
    if (!draftKeyFor(snap) || !snap.modelId) return null;
    return {
      workspace: snap.workspacePath,
      session_id: snap.session ? String(snap.session.id) : null,
      agent: str(snap.agent, 'build'),
      model: snap.modelId,
    };
  }

  function actionTarget(snap) {
    var chat = chatTarget(snap);
    if (!chat) return null;
    var turn = snap.activeTurnId;
    // No token is published for a pending turn or a hidden command.
    if (snap.busy && (!chat.session_id || typeof turn !== 'string' || !turn)) return null;
    if (!snap.busy && turn != null) return null;
    return { chat: chat, mode: snap.mode, turn: turn || null };
  }

  function stillDisplayed(target) {
    var current = actionTarget(snapshot());
    return current && (current.turn === null || current.turn === target.turn) &&
      JSON.stringify(current.chat) === JSON.stringify(target.chat);
  }

  function bindTurnControl(button, activate, home) {
    // A poll can switch the action's owner while a finger or key is held.
    var pressedFor = null;
    function owner() {
      return JSON.stringify([actionTarget(snapshot()), home && state.homePressEpoch]);
    }
    function remember() { pressedFor = owner(); }
    button.addEventListener('pointerdown', remember);
    button.addEventListener('pointercancel', function () {
      if (home) cancelHomePress();
      else pressedFor = null;
    });
    if (home) button.addEventListener('blur', cancelHomePress);
    button.addEventListener('keydown', function (event) {
      if (event.key !== 'Enter' && event.key !== ' ') return;
      if (event.repeat || (home && (event.isComposing || event.keyCode === 229))) event.preventDefault();
      else remember();
    });
    button.addEventListener('click', function (event) {
      var stale = pressedFor !== null && pressedFor !== owner();
      pressedFor = null;
      if (!button.disabled && !stale && event.detail < 2) activate();
    });
  }

  // Phone pages can outlive several desktop selections. A model id can
  // recur under a different provider, and a restored chat can reuse its id.
  function pickerRoute(snap, id) {
    if (!snap || typeof id !== 'string' || !id || id.trim() !== id) return null;
    var selected = null;
    for (var i = 0; i < snap.models.length; i++) {
      var row = snap.models[i];
      if (!row || row.id !== id) continue;
      if (selected || typeof row.provider !== 'string' || !row.provider || row.provider.trim() !== row.provider) return null;
      selected = row;
    }
    return selected;
  }

  // The native review binds private routes without publishing endpoints.
  // Missing on an older host, null on an invalid or stale modern display.
  function pickerReceipt(value) {
    if (value === undefined) return undefined;
    var digest = /^[0-9a-f]{64}$/;
    if (!value || typeof value !== 'object' || Object.keys(value).length !== 2 ||
        typeof value.owner !== 'string' || !digest.test(value.owner) ||
        typeof value.catalog !== 'string' || !digest.test(value.catalog)) return null;
    return { owner: value.owner, catalog: value.catalog };
  }

  function activePickerRoute(snap) {
    if (!pickerTarget(snap) || snap.picker === null) return null;
    var chat = snap.session;
    if (chat) {
      if (chat.mode !== snap.mode || (snap.pickerCreatedAt !== undefined &&
          (!Number.isSafeInteger(snap.pickerCreatedAt) || snap.pickerCreatedAt < 0))) return null;
      var listed = snap.sessions.filter(function (row) { return row.id === chat.id; });
      if (listed.length > 1 || listed.some(function (row) {
        return row.parentId || (row.createdAt && row.createdAt !== chat.createdAt) ||
          (row.modelId && row.modelId !== chat.modelId);
      })) return null;
    }
    return pickerRoute(snap, snap.modelId);
  }

  // Older clients only have a top-level variant list. When both lists
  // exist they must describe the same choices, including Default.
  function pickerVariants(snap, route) {
    if (!route) return null;
    var offered = pickField(route, 'reasoningVariants', 'reasoning_variants');
    var variants = snap.reasoningVariants;
    if (offered !== undefined && (!Array.isArray(offered) || offered.length !== variants.length)) return null;
    var ids = [];
    for (var i = 0; i < variants.length; i++) {
      var id = variants[i].id;
      if (typeof id !== 'string' || !/^(default|minimal|low|medium|high|xhigh|max|persistent)$/.test(id) ||
          ids.indexOf(id) !== -1 || (id === 'default' && i !== 0) ||
          (variants[i].label && str(variants[i].label).toLowerCase() !== id)) return null;
      if (offered && (!offered[i] || offered[i].id !== id ||
          (offered[i].label && str(offered[i].label).toLowerCase() !== id))) return null;
      ids.push(id);
    }
    if ((!offered || !offered.length) && ids[0] !== 'default') ids.unshift('default');
    return ids[0] === 'default' && ids.indexOf(currentEffortId(snap)) !== -1 ? ids : null;
  }

  // Display normalization fills missing values on older hosts. Saving a
  // fallback needs an explicit modern snapshot, including the original row.
  function reviewField(row, camel, snake) {
    if (row[camel] !== undefined && row[snake] !== undefined && row[camel] !== row[snake]) return undefined;
    return pickField(row, camel, snake);
  }

  function reviewedBuild(raw, snap) {
    var chat = snap.session;
    if (!snap.picker || !chat || raw.agent !== 'build' || raw.busy !== false ||
        (raw.mode !== 'plan' && raw.mode !== 'build') || !Array.isArray(raw.sessions) ||
        typeof chat.id !== 'string' || !chat.id || typeof chat.modelId !== 'string' ||
        !chat.modelId || chat.modelId.trim() !== chat.modelId || !Number.isSafeInteger(snap.pickerCreatedAt) ||
        snap.pickerCreatedAt <= 0 || reviewField(raw, 'workspacePath', 'workspace_path') !== snap.workspacePath ||
        reviewField(raw, 'modelId', 'model_id') !== snap.modelId ||
        reviewField(raw, 'baseModelId', 'base_model_id') !== snap.modelId ||
        reviewField(raw, 'reasoningEffort', 'reasoning_effort') !== snap.reasoningEffort) return false;
    function matches(row) {
      return row.mode === raw.mode && reviewField(row, 'parentId', 'parent_id') === null &&
        reviewField(row, 'createdAt', 'created_at') === snap.pickerCreatedAt &&
        reviewField(row, 'modelId', 'model_id') === chat.modelId;
    }
    return matches(raw.session) && raw.sessions.every(function (row) {
      return row && (row.id !== chat.id || matches(row));
    }) && !!pickerVariants(snap, activePickerRoute(snap));
  }

  function modelFallback(raw, snap) {
    if (!reviewedBuild(raw, snap) || snap.session.modelId === snap.modelId ||
        snap.models.some(function (row) { return !row || row.id === snap.session.modelId; })) return null;
    return {
      saved_model: snap.session.modelId,
      created_at: snap.pickerCreatedAt,
      provider: pickerRoute(snap, snap.modelId).provider,
    };
  }

  function pickerOwner(snap, kind) {
    var route = activePickerRoute(snap);
    if (!route) return null;
    var options = kind === 'variant' ? pickerVariants(snap, route) : snap.models.map(function (row) {
      return row && [row.id, row.provider];
    });
    if (!options || (kind === 'variant' && options.length <= 1)) return null;
    var chat = snap.session;
    return JSON.stringify([pickerTarget(snap), snap.picker, snap.reasoningEffort, snap.mode, route.provider,
      snap.pickerCreatedAt, chat && chat.modelId, pickField(snap, 'baseModelId', 'base_model_id'),
      kind === 'model' && snap.modelFallback, options]);
  }

  function confirmsPickerChoice(kind, snap, body, route, data) {
    var next = buildState(data).snapshot;
    var target = pickerTarget(next);
    var active = activePickerRoute(next);
    if (snap.picker ? !next.picker || next.picker.catalog !== snap.picker.catalog ||
        next.picker.owner === snap.picker.owner : next.picker !== undefined) return false;
    if (!target || !active || active.provider !== route.provider || next.mode !== snap.mode ||
        target.workspace !== body.target.workspace || target.session_id !== body.target.session_id ||
        target.model !== body.modelId || next.pickerCreatedAt !== snap.pickerCreatedAt) return false;
    var base = pickField(next, 'baseModelId', 'base_model_id');
    var previous = pickField(snap, 'baseModelId', 'base_model_id');
    if (kind === 'variant') {
      return target.agent === body.target.agent && base === previous &&
        (!next.session || next.session.modelId === snap.session.modelId) &&
        pickField(data.snapshot, 'reasoningEffort', 'reasoning_effort') !== undefined &&
        currentEffortId(next) === (body.reasoningEffort || 'default') && !!pickerVariants(next, active);
    }
    if (body.fallback && (!reviewedBuild(data.snapshot, next) || next.reasoningEffort !== snap.reasoningEffort ||
        next.models.some(function (row) { return !row || row.id === body.fallback.saved_model; }))) return false;
    var prior = pickerRoute(next, body.target.model);
    return target.agent === 'build' && prior && prior.provider === pickerRoute(snap, body.target.model).provider &&
      !!pickerVariants(next, active) &&
      ((previous === undefined && base === undefined) || base === body.modelId) &&
      (!next.session || (!snap.session.modelId && !next.session.modelId) || next.session.modelId === body.modelId);
  }

  async function applyPickerChoice(kind, snap, body) {
    var owner = pickerOwner(snap, kind);
    var route = pickerRoute(snap, body.modelId);
    var changed = { ok: false, error: { message: 'The chat or model changed. Check your choice and try again.' } };
    body.target = pickerTarget(snap);
    if (!owner || !route || !body.target) return changed;
    if (snap.picker) body.picker = snap.picker;
    if (kind === 'variant') {
      var offered = pickerVariants(snap, route);
      if (!offered || offered.indexOf(body.reasoningEffort || 'default') === -1) return changed;
    }
    var applied = false;
    var res = await performAction(kind, '/api/model', body, {
      silent: true,
      onState: function (data) {
        if ((body.fallback && modelOverlay.hidden) || owner !== pickerOwner(snapshot(), kind) ||
            !confirmsPickerChoice(kind, snap, body, route, data)) return;
        applied = true;
        applyState(data);
      },
    });
    if (!applied && ((body.fallback && modelOverlay.hidden) || owner !== pickerOwner(snapshot(), kind))) return { skipped: true };
    return res.ok && !applied ? changed : res;
  }

  function dismissalOwner(snap) {
    // The drawer and Rename can also close during a running turn.
    return pickerOwner(snap, 'model') || JSON.stringify([
      draftKeyFor(snap), actionTarget(snap), snap && snap.pickerCreatedAt, snap && snap.picker,
    ]);
  }

  function forgetDismissalTap() {
    state.dismissalTap = null;
  }

  function plainTap(event) {
    return event.detail > 0 && event.button === 0 && !event.ctrlKey && !event.metaKey &&
      !event.shiftKey && !event.altKey;
  }

  function pendingTap(kind, event) {
    return { pending: kind, x: event.clientX, y: event.clientY, at: event.timeStamp };
  }

  // Only a deliberate dismissal arms the guard. An async choice may have
  // changed the chat or model, so bind the *new* controls at that point.
  function finishDismissal(kind, deliberate) {
    var tap = state.dismissalTap;
    if (!tap || tap.pending !== kind) return;
    if (!deliberate || overlayContainer()) {
      forgetDismissalTap();
      return;
    }
    tap.pending = null;
    tap.refocus = kind === 'starter' || kind === 'home-draft';
    tap.owner = dismissalOwner(snapshot());
    tap.draft = state.draftRevision;
  }

  // A fast second tap can land on Send or a suggestion underneath a
  // disappearing sheet. Measure from the original tap, even after a slow
  // response. Other clicks, keyboard actions and scrolling remain independent.
  function guardDismissalTap(event) {
    var tap = state.dismissalTap;
    forgetDismissalTap();
    if (!plainTap(event)) return;
    var overlay = overlayContainer();
    if (overlay) {
      // The same point may become a Skip confirmation after the first tap.
      if (overlay.kind === 'question' && questionReview && questionReview.tap) {
        var previous = questionReview.tap;
        questionReview.tap = null;
        if ((event.target === questionSubmit || event.target === questionSkipConfirm) &&
            event.timeStamp - previous.at <= 400 &&
            Math.hypot(event.clientX - previous.x, event.clientY - previous.y) <= 24) {
          questionPress = null;
          event.preventDefault();
          event.stopPropagation();
          return;
        }
      }
      if (overlay.kind !== 'permission') {
        state.dismissalTap = pendingTap(overlay.kind, event);
      }
      return;
    }
    if (!tap || tap.pending || tap.draft !== state.draftRevision ||
        tap.owner !== dismissalOwner(snapshot()) || event.timeStamp < tap.at ||
        event.timeStamp - tap.at > 400 || Math.hypot(event.clientX - tap.x, event.clientY - tap.y) > 24) return;
    state.sendPress = null;
    state.draftPress = null;
    state.suggestionPress = null;
    event.preventDefault();
    event.stopPropagation();
    if (tap.refocus) focusComposer();
  }

  async function chooseModel(modelId) {
    var snap = snapshot();
    if (!snap || state.actionInFlight || modelOverlay.hidden) return;
    var body = { modelId: modelId };
    if (modelId === snap.modelId && snap.modelFallback) body.fallback = snap.modelFallback;
    else if (modelId === snap.modelId && str(snap.agent, 'build') === 'build') {
      closeModelSheet(true);
      return;
    }
    var issue = connectionIssueMessage();
    if (issue) {
      clearModelError();
      showModelError(issue);
      focusModelRow(modelId);
      return;
    }
    clearModelError();
    state.modelPendingId = modelId;
    state.modelListSig = null;
    var res = await applyPickerChoice('model', snap, body);
    state.modelPendingId = null;
    state.modelListSig = null;
    if (res.skipped) return;
    if (res.ok) {
      closeModelSheet(true);
      announce(body.fallback ? 'Model saved for this chat.' : 'Model set to ' + pickerName(currentModel()) + '.');
    } else if (state.authenticated) {
      var message = res.error && res.error.message ? res.error.message : "Couldn't change the model. Please try again.";
      if (!modelOverlay.hidden) {
        showModelError(message);
        renderModelList();
        focusModelRow(modelId);
      }
    }
  }

  async function chooseVariant(effortId) {
    var snap = snapshot();
    if (!snap || state.actionInFlight || variantOverlay.hidden) return;
    if (String(effortId).toLowerCase() === currentEffortId(snap).toLowerCase()) {
      closeVariantSheet(true);
      return;
    }
    var issue = connectionIssueMessage();
    if (issue) {
      clearVariantError();
      showVariantError(issue);
      focusVariantRow(effortId);
      return;
    }
    clearVariantError();
    state.variantPendingId = String(effortId);
    state.variantListSig = null;
    var body = { modelId: snap.modelId, reasoningEffort: String(effortId).toLowerCase() === 'default' ? null : effortId };
    var res = await applyPickerChoice('variant', snap, body);
    state.variantPendingId = null;
    state.variantListSig = null;
    if (res.skipped) return;
    if (res.ok) {
      closeVariantSheet(true);
      announce('Reasoning effort set to ' + effortLabel(effortId) + '.');
    } else if (state.authenticated) {
      var message = res.error && res.error.message ? res.error.message : "Couldn't change the reasoning effort. Please try again.";
      if (!variantOverlay.hidden) {
        showVariantError(message);
        renderVariantList();
        focusVariantRow(effortId);
      }
    }
  }

  async function submitRename() {
    if (state.actionInFlight || renameOverlay.hidden || state.renameComposing || !ownsRenameDialog()) return;
    var target = state.renameTarget;
    var title = renameInput.value.trim();
    clearRenameError();
    if (!title) {
      showRenameError('Enter a session title.');
      try {
        renameInput.focus({ preventScroll: true });
      } catch (_) {}
      return;
    }
    var issue = connectionIssueMessage();
    if (issue) {
      showRenameError(issue);
      return;
    }
    var res = await performAction('rename', '/api/session/rename', { title: title, target: target }, { silent: true });
    if (state.renameTarget !== target) return;
    if (res.ok) {
      var current = renameTarget(snapshot());
      var confirmed = current && current.workspace === target.workspace &&
        current.session_id === target.session_id && current.title === title;
      closeRenameDialog(!!confirmed);
      if (confirmed) announce('Session renamed to ' + title + '.');
    } else if (state.authenticated) {
      var message = res.error && res.error.message ? res.error.message : "Couldn't rename the session. Please try again.";
      if (!renameOverlay.hidden) {
        showRenameError(message);
        window.requestAnimationFrame(function () {
          if (state.renameTarget !== target || renameOverlay.hidden) return;
          if (!renameOverlay.contains(document.activeElement)) {
            try {
              renameInput.focus({ preventScroll: true });
            } catch (_) {}
          }
        });
      }
    }
  }

  function promptReceiptMatches(data, next, target, mode) {
    // The desktop may have switched chats between admission and its reply.
    // Only the actual send result can identify a newly created thread.
    var receipt = data.promptResult;
    if (!receipt || !next.session || !draftKeyFor(next) ||
        typeof receipt.session_id !== 'string' || !receipt.session_id ||
        receipt.session_id !== String(next.session.id) ||
        next.workspacePath !== target.workspace || str(next.agent, 'build') !== target.agent ||
        next.modelId !== target.model || next.mode !== mode) return false;
    var created = receipt.created_session_at;
    if (target.session_id === null) {
      if (receipt.created_workspace !== target.workspace) return false;
      if (created === undefined) return true; // Older hosts only returned the workspace.
      // Read the wire value. Display normalization accepts strings and
      // defaults missing dates to zero, neither of which proves ownership.
      var row = data.snapshot.session;
      return Number.isSafeInteger(created) && created >= 0 &&
        pickField(row, 'createdAt', 'created_at') === created &&
        (row.created_at === undefined || row.created_at === created);
    }
    return created === undefined && receipt.created_workspace == null && receipt.session_id === target.session_id;
  }

  // A poll can refill the same control with another chat's unsent text
  // while a pointer or Space is held. Never retarget an in-progress press.
  function sendPressOwner() {
    var snap = snapshot();
    var target = pickerTarget(snap);
    if (!target) return null;
    var route = pickerRoute(snap, target.model);
    return JSON.stringify([target, snap.mode, snap.pickerCreatedAt, snap.session && snap.session.modelId,
      pickField(snap, 'baseModelId', 'base_model_id'), route && route.provider, snap.reasoningEffort]);
  }

  function rememberSendPress() {
    state.sendPress = {
      owner: sendPressOwner(), key: state.draftKey, revision: state.draftRevision, text: promptInput.value,
    };
  }

  function cancelSendPress() {
    // Drop the captured text immediately. Ignore a delayed click from the
    // cancelled press, but allow a new key, pointer or direct activation.
    if (state.sendPress && !state.sendPress.cancelled) state.sendPress = { cancelled: true };
  }

  function staleSendPress() {
    var press = state.sendPress;
    return press && (press.cancelled || !press.owner || press.owner !== sendPressOwner() ||
      press.key !== state.draftKey || press.revision !== state.draftRevision || press.text !== promptInput.value);
  }

  async function sendPrompt() {
    if (state.actionInFlight) return;
    var snap = snapshot();
    var target = pickerTarget(snap);
    if (!target || state.draftKey !== draftKeyFor(snap)) return;
    var rawValue = promptInput.value;
    var text = rawValue.trim();
    if (!text) return;
    var issue = connectionIssueMessage();
    if (issue) {
      setActionError(issue);
      updateComposer();
      return;
    }
    // Invalidate any poll that started before the button was pressed.
    var send = { key: state.draftKey, revision: state.draftRevision, epoch: ++state.epoch };
    state.sending = send;
    state.actionInFlight = 'prompt';
    clearActionError();
    updateChrome();
    function current() {
      return state.authenticated && state.sending === send &&
        state.epoch === send.epoch && state.draftKey === send.key;
    }
    try {
      var data = await request('/api/prompt', {
        method: 'POST', body: { prompt: text, target: target, mode: snap.mode },
      });
      if (!current()) return;
      var next = isStatePayload(data) && buildState(data).snapshot;
      if (!next || !promptReceiptMatches(data, next, target, snap.mode)) {
        checkStoredDraft();
        var kept = state.drafts[send.key].issue ? 'Keep this tab open to retain your draft.' : 'Your draft is saved.';
        setActionError('The desktop did not confirm this chat. ' + kept + ' Check the chat before sending again.');
        return;
      }
      state.pollFailures = 0;
      if (state.connection !== 'live') setConnection('live');
      var edited = state.draftRevision !== send.revision || promptInput.value !== rawValue;
      if (!edited) {
        clearDraft(send.key, rawValue);
      } else if (target.session_id === null) {
        transferDraft(send.key, draftKeyFor(next), promptInput.value);
      }
      applyState(data, { edited: edited });
      state.pinnedToBottom = true;
      window.requestAnimationFrame(function () {
        if (state.draftKey === draftKeyFor(next)) scrollToBottom(false);
      });
      announce('Prompt sent. TruongCode is working.');
    } catch (err) {
      if (!current()) return;
      if (err && err.kind === 'unauthorized') {
        handleUnauthorized();
        return;
      }
      if (err && (err.kind === 'network' || err.kind === 'timeout')) registerNetworkFailure(false);
      var reason = err && err.message ? err.message : 'Please try again.';
      setActionError('Couldn’t send your prompt. ' + reason, 'Couldn’t send your prompt. Please try again.');
    } finally {
      if (state.sending === send) {
        state.sending = null;
        state.actionInFlight = null;
        updateChrome();
        if (state.authenticated) queueRefresh();
        if (state.authenticated && promptInput.value === '' && state.view === 'session' && permissionOverlay.hidden) {
          focusComposer();
        }
      }
    }
  }

  async function cancelPrompt() {
    if (state.actionInFlight) return;
    var target = actionTarget(snapshot());
    if (!target || !target.turn) return;
    var issue = connectionIssueMessage();
    if (issue) {
      setActionError(issue);
      return;
    }
    var res = await performAction('cancel', '/api/cancel', { target: target }, { prefix: 'Couldn’t stop TruongCode.' });
    if (res.ok && stillDisplayed(target)) {
      announce('Stop requested.');
      state.pinnedToBottom = true;
      window.requestAnimationFrame(function () {
        if (stillDisplayed(target)) scrollToBottom(false);
      });
    }
  }

  async function submitPermission(decision) {
    var p = state.permission;
    if (!p.open || p.submitting || p.awaiting) return;
    var pending = pendingPermissions();
    var req = pending[0];
    if (!req || p.requestId !== String(req.id) || p.context !== reviewContext(req)) return;
    if (state.actionInFlight === 'permission') return;
    if (decision === 'allow_always' && requiresOneTimeConsent(req)) return;
    var review = sessionReview(req);
    if (decision === 'allow' && review && (review.missingPreview || review.desktopOnly)) return;
    p.submitting = true;
    p.chosen = decision;
    p.error = null;
    clearActionError();
    state.actionInFlight = 'permission';
    updateChrome();
    syncPermissionButtons();
    var requestId = req.id;
    try {
      var data = await request('/api/permission', { method: 'POST', body: { requestId: requestId, decision: decision } });
      if (review && state.permission !== p) return;
      if (!isStatePayload(data)) throw new ApiError('bad', 'The server returned an unexpected response.', 0);
      state.pollFailures = 0;
      if (state.connection !== 'live') setConnection('live');
      applyState(data);
      if (state.permission.open && state.permission.requestId === String(requestId)) {
        state.permission.submitting = false;
        state.permission.awaiting = true;
        syncPermissionButtons();
      }
      announce(decision === 'deny' ? 'Permission denied.' : decision === 'allow_always' ? 'Permission always allowed.' : 'Permission allowed once.');
    } catch (err) {
      if (err && err.kind === 'unauthorized') {
        handleUnauthorized();
        return;
      }
      if (err && (err.kind === 'network' || err.kind === 'timeout')) registerNetworkFailure(false);
      if (state.permission === p && p.open) {
        state.permission.submitting = false;
        state.permission.awaiting = false;
        state.permission.chosen = null;
        state.permission.error = err && err.message ? err.message : 'Couldn’t send your decision. Please try again.';
        syncPermissionButtons();
        window.requestAnimationFrame(function () {
          if (permissionOverlay.hidden || state.permission !== p) return;
          if (chatHandoff(req) || !permissionOverlay.contains(document.activeElement)) {
            try {
              (chatHandoff(pendingPermissions()[0]) ? permissionDialog : permAllowBtn).focus({ preventScroll: true });
            } catch (_) {}
          }
        });
      }
    } finally {
      state.actionInFlight = null;
      updateChrome();
      if (state.authenticated) queueRefresh();
    }
  }

  async function handleLogout() {
    if (state.actionInFlight) return;
    state.actionInFlight = 'logout';
    clearActionError();
    updateChrome();
    try {
      await request('/api/auth/logout', { method: 'POST', body: {} });
      state.actionInFlight = null;
      enterLoggedOut('Disconnected. Pair again to reconnect.');
    } catch (err) {
      state.actionInFlight = null;
      if (err && err.kind === 'unauthorized') {
        enterLoggedOut('Session ended. Pair again to reconnect.');
        return;
      }
      if (err && (err.kind === 'network' || err.kind === 'timeout')) registerNetworkFailure(false);
      setActionError('Couldn’t disconnect. ' + (err && err.message ? err.message : 'Please try again.'), 'Couldn’t disconnect. Please try again.');
      updateChrome();
    }
  }

  /* ============================================================ state applying */

  function applyState(raw, confirmedSend) {
    var prev = state.data;
    var prevSnap = prev && prev.snapshot ? prev.snapshot : null;
    var prevBusy = !!(prevSnap && prevSnap.busy);
    state.data = buildState(raw);
    if (!document.hidden) questionAwaitingRefresh = false;
    state.epoch += 1;
    var snap = state.data.snapshot;
    // A partial poll cannot silently downgrade an already guarded page.
    if (prevSnap && prevSnap.picker !== undefined && snap.picker === undefined) snap.picker = null;
    if (pendingPermissions().length) {
      cancelHomePress();
      forgetDismissalTap();
    } else if (state.dismissalTap && !state.dismissalTap.pending &&
        state.dismissalTap.owner !== dismissalOwner(snap)) forgetDismissalTap();
    // Let confirmed actions restore focus after their controls re-enable.
    // Polls retire only sheets whose actual choices or owner changed.
    if (prevSnap && !modelOverlay.hidden && state.actionInFlight !== 'model' &&
        pickerOwner(prevSnap, 'model') !== pickerOwner(snap, 'model')) closeModelSheet(false);
    if (prevSnap && !variantOverlay.hidden && state.actionInFlight !== 'variant' &&
        pickerOwner(prevSnap, 'variant') !== pickerOwner(snap, 'variant')) closeVariantSheet(false);
    if (state.renameTarget && state.actionInFlight !== 'rename' && !ownsRenameDialog()) {
      closeRenameDialog(false, true);
      if (!pendingPermissions().length) setActionError('The chat or its title changed. Reopen Rename to review it.');
    }
    if (!state.actionInFlight) {
      if (!modelOverlay.hidden) renderModelList();
      if (!variantOverlay.hidden) renderVariantList();
    }
    if (staleSendPress()) cancelSendPress();
    if (prevSnap && prevSnap.transcriptOwner !== snap.transcriptOwner) state.pinnedToBottom = true;
    var newKey = draftKeyFor(snap);
    if (newKey !== state.draftKey || replacedConflict(newKey, snap)) {
      // Failed edits stay in memory with their owner. Never replay a
      // previous tab's value over a newer save just because we switched.
      closeDraftReview();
      state.draftKey = newKey;
      setComposerValue(loadDraft(newKey), {
        silent: true, renew: true, keepSelection: confirmedSend && confirmedSend.edited,
      });
      state.pinnedToBottom = true;
      state.transcriptSig = null;
    } else if (newKey && (confirmedSend || (prevSnap && prevSnap.pickerCreatedAt !== snap.pickerCreatedAt))) {
      closeDraftReview();
      setComposerValue(confirmedSend && !confirmedSend.edited ? '' : promptInput.value, {
        silent: true, renew: true, keepSelection: confirmedSend && confirmedSend.edited,
      });
    }
    updateHeader();
    renderNavigation();
    renderHome();
    renderTranscript(prev);
    renderBanners();
    renderPermission();
    updateComposer();
    updateDocumentTitle();
    if (prevSnap) {
      if (state.data.question && (!prev.question || prev.question.owner !== state.data.question.owner) &&
          state.view === 'session' && !overlayContainer()) announce('A question is ready in this chat.');
      else if (!prevBusy && snap.busy) announce('TruongCode is working.');
      else if (prevBusy && !snap.busy) announce('TruongCode finished working.');
    }
  }

  function renderAll() {
    updateHeader();
    renderNavigation();
    renderHome();
    renderTranscript();
    renderBanners();
    renderPermission();
    updateComposer();
    updateDocumentTitle();
  }

  /* ============================================================= polling sync */

  function schedulePoll(delay) {
    if (pollTimer) {
      window.clearTimeout(pollTimer);
      pollTimer = null;
    }
    if (!state.authenticated) return;
    var hidden = typeof document !== 'undefined' && !!document.hidden;
    var ms;
    if (typeof delay === 'number') ms = delay;
    else if (state.connection === 'live') ms = hidden ? HIDDEN_POLL_MS : POLL_MS;
    else ms = hidden ? HIDDEN_POLL_MS : Math.min(2400, POLL_MS + state.pollFailures * 450);
    pollTimer = window.setTimeout(function () {
      pollTimer = null;
      void pollState();
    }, Math.max(0, ms));
  }

  function queueRefresh() {
    if (!state.authenticated) return;
    state.refreshQueued = true;
    if (!pollInFlight) {
      state.refreshQueued = false;
      schedulePoll(0);
    }
  }

  function registerNetworkFailure(fromPoll) {
    state.pollFailures = Math.min(99, state.pollFailures + 1);
    if (typeof navigator !== 'undefined' && navigator.onLine === false) {
      state.pollFailures = Math.max(state.pollFailures, OFFLINE_AFTER_FAILURES);
    }
    setConnection(state.pollFailures >= OFFLINE_AFTER_FAILURES ? 'offline' : 'reconnecting');
    if (!fromPoll) schedulePoll(450);
  }

  async function pollState() {
    if (!state.authenticated || pollInFlight) return;
    if (state.actionInFlight) {
      schedulePoll(120);
      return;
    }
    pollInFlight = true;
    var epochAtStart = state.epoch;
    try {
      var data = await request('/api/state', { timeoutMs: 6500 });
      if (!state.authenticated || epochAtStart !== state.epoch || state.actionInFlight) return;
      if (!isStatePayload(data)) throw new ApiError('bad', 'The server returned an unexpected response.', 0);
      applyState(data);
      state.pollFailures = 0;
      if (state.connection !== 'live') setConnection('live');
    } catch (err) {
      if (!state.authenticated || epochAtStart !== state.epoch || state.actionInFlight) return;
      if (err && err.kind === 'unauthorized') {
        handleUnauthorized();
        return;
      }
      registerNetworkFailure(true);
    } finally {
      pollInFlight = false;
      if (state.authenticated) {
        if (state.refreshQueued) {
          state.refreshQueued = false;
          schedulePoll(0);
        } else {
          schedulePoll();
        }
      }
    }
  }

  async function loadInitialState() {
    state.connection = 'connecting';
    updateStatusPill();
    updateChrome();
    renderBanners();
    try {
      var data = await request('/api/state', { timeoutMs: 8000 });
      if (!state.authenticated) return;
      if (!isStatePayload(data)) throw new ApiError('bad', 'The server returned an unexpected response.', 0);
      applyState(data);
      state.pollFailures = 0;
      setConnection('live');
    } catch (err) {
      if (!state.authenticated) return;
      if (err && err.kind === 'unauthorized') {
        handleUnauthorized();
        return;
      }
      registerNetworkFailure(false);
    }
  }

  /* ================================================================ login flow */

  function setLoginError(message) {
    var text = safeErrorText(message, 'Pairing failed. Please try again.');
    loginError.textContent = text;
    loginError.hidden = false;
  }

  function hideLoginError() {
    loginError.hidden = true;
    loginError.textContent = '';
  }

  function clearLoginLock() {
    if (login.lockTimer) {
      window.clearInterval(login.lockTimer);
      login.lockTimer = null;
    }
    login.lockBase = '';
  }

  function updateLoginControls() {
    var digits = pinInput.value.replace(/\D/g, '');
    var locked = login.lockedUntil > Date.now();
    var submitting = login.submitting;
    pinInput.disabled = submitting || locked;
    pairBtn.disabled = submitting || locked || digits.length !== 6;
    pairBtn.setAttribute('aria-busy', submitting ? 'true' : 'false');
    var spinner = pairBtn.querySelector('.btn-spinner');
    if (spinner) spinner.hidden = !submitting;
    var label = pairBtn.querySelector('.btn-label');
    if (label) label.textContent = submitting ? 'Pairing…' : 'Pair';
    var iconEl = pairBtn.querySelector('.login-submit-icon');
    if (iconEl) iconEl.hidden = submitting;
  }

  function startLoginLockout(seconds, serverMessage) {
    clearLoginLock();
    var secs = clampInt(seconds, 30, 1, 3600);
    var base = safeErrorText(serverMessage, 'Too many attempts.');
    base = base.replace(/[.\s]+$/, '');
    login.lockBase = base;
    login.lockedUntil = Date.now() + secs * 1000;
    setLoginError(base + '. Try again in ' + secs + 's.');
    updateLoginControls();
    login.lockTimer = window.setInterval(function () {
      var remaining = Math.ceil((login.lockedUntil - Date.now()) / 1000);
      if (remaining <= 0) {
        clearLoginLock();
        login.lockedUntil = 0;
        hideLoginError();
        updateLoginControls();
        focusPinInput();
        return;
      }
      loginError.textContent = login.lockBase + '. Try again in ' + remaining + 's.';
    }, 250);
  }

  function showLoginNotice(notice) {
    if (notice) {
      loginNoticeText.textContent = notice;
      loginNotice.hidden = false;
    } else {
      loginNoticeText.textContent = '';
      loginNotice.hidden = true;
    }
  }

  function showLogin(notice) {
    bootView.hidden = true;
    remoteApp.hidden = true;
    loginView.hidden = false;
    document.title = 'TruongCode Remote';
    login.submitting = false;
    clearLoginLock();
    login.lockedUntil = 0;
    hideLoginError();
    pinInput.value = '';
    loginProgress.textContent = '';
    showLoginNotice(notice || '');
    updateLoginControls();
    updateVersionLabels();
    window.requestAnimationFrame(focusPinInput);
  }

  function hideLogin() {
    loginView.hidden = true;
    bootView.hidden = true;
    remoteApp.hidden = false;
  }

  function enterLoggedOut(notice) {
    closeChatFind(false);
    interruptTranscriptJump();
    state.authenticated = false;
    state.actionInFlight = null;
    state.epoch += 1;
    if (pollTimer) {
      window.clearTimeout(pollTimer);
      pollTimer = null;
    }
    state.refreshQueued = false;
    forgetDismissalTap();
    closeAllOverlays();
    clearAllDrafts();
    state.transcriptViewport = null;
    transcriptEl.replaceChildren();
    state.data = null;
    state.transcriptSig = null;
    state.navSig = null;
    state.homeSig = null;
    state.bannerSig = null;
    state.draftKey = null;
    state.sending = null;
    state.pinnedToBottom = true;
    state.actionError = null;
    state.view = 'session';
    state.pollFailures = 0;
    state.connection = 'connecting';
    renewPromptInput('', false);
    renderDrawerError();
    showLogin(notice || 'Your session ended. Pair again to reconnect.');
    announce('Signed out. Pair again to reconnect.');
  }

  function handleUnauthorized() {
    if (!state.authenticated) return;
    enterLoggedOut('Your session ended. Pair again to reconnect.');
  }

  function closeAllOverlays() {
    questionReview = null;
    questionPress = null;
    closeQuestion(false, false);
    closeDrawer(false);
    closeModelSheet(false);
    closeVariantSheet(false);
    closeRenameDialog(false, true);
    if (!permissionOverlay.hidden) {
      permissionOverlay.hidden = true;
      permissionError.hidden = true;
      permissionError.textContent = '';
      resetPermissionState();
    }
    syncInert();
  }

  async function submitPin(rawCode, opts) {
    opts = opts || {};
    if (login.submitting) return;
    if (Date.now() < login.lockedUntil) return;
    var pin = str(rawCode).replace(/\D/g, '').slice(0, 6);
    if (pin.length !== 6) {
      setLoginError('Enter the 6 digits shown in TruongCode → Settings → Server.');
      focusPinInput();
      return;
    }
    login.submitting = true;
    hideLoginError();
    updateLoginControls();
    loginProgress.textContent = 'Pairing this device…';
    try {
      await request('/api/auth', { method: 'POST', body: { pin: pin }, timeoutMs: 9000 });
      login.submitting = false;
      loginProgress.textContent = '';
      pinInput.value = '';
      await enterAppFromLogin();
    } catch (err) {
      login.submitting = false;
      loginProgress.textContent = '';
      if (err && err.status === 429) {
        startLoginLockout(err.retryAfterSeconds != null ? err.retryAfterSeconds : 30, err.message || 'Too many attempts.');
      } else if (err && err.status === 401) {
        pinInput.value = '';
        setLoginError(err.message || 'That pairing code isn’t right. Check Settings → Server and try again.');
        updateLoginControls();
        focusPinInput();
      } else if (err && (err.kind === 'network' || err.kind === 'timeout')) {
        setLoginError("Can't reach the TruongCode server. Check that you're on the same network and try again.");
        updateLoginControls();
      } else {
        setLoginError(err && err.message ? err.message : 'Pairing failed. Please try again.');
        updateLoginControls();
      }
    }
  }

  async function enterAppFromLogin() {
    state.authenticated = true;
    state.actionInFlight = null;
    state.actionError = null;
    state.data = null;
    state.epoch += 1;
    state.connection = 'connecting';
    state.pollFailures = 0;
    state.refreshQueued = false;
    state.view = 'session';
    state.transcriptSig = null;
    state.navSig = null;
    state.homeSig = null;
    state.bannerSig = null;
    state.draftKey = null;
    state.sending = null;
    state.pinnedToBottom = true;
    hideLogin();
    syncInert();
    updateStatusPill();
    renderAll();
    await loadInitialState();
    if (!state.authenticated) return;
    schedulePoll();
    if (state.view === 'session' && permissionOverlay.hidden) focusComposer();
  }

  /* ======================================================== hash deep link */

  function consumePairHash() {
    var hash = str(window.location.hash);
    if (!hash || hash.length < 2) return { present: false, code: '' };
    var params;
    try {
      params = new URLSearchParams(hash.replace(/^#/, ''));
    } catch (_) {
      return { present: false, code: '' };
    }
    if (!params.has('pair')) return { present: false, code: '' };
    var raw = params.get('pair') || '';
    try {
      window.history.replaceState(null, '', window.location.pathname + window.location.search);
    } catch (_) {
      try {
        window.location.hash = '';
      } catch (__) {}
    }
    return { present: true, code: raw.replace(/\D/g, '').slice(0, 6) };
  }

  async function fetchHealth() {
    try {
      var data = await request('/api/health', { timeoutMs: 4000 });
      if (data && typeof data === 'object' && data.app === 'truongcode' && typeof data.version === 'string') {
        state.health = { ok: !!data.ok, app: data.app, version: data.version.slice(0, 40) };
        updateVersionLabels();
      }
    } catch (_) {
      /* Health is optional branding; pairing still works without it. */
    }
  }

  async function fetchAuthStatus() {
    try {
      var data = await request('/api/auth/status', { timeoutMs: 4500 });
      if (data && typeof data === 'object' && typeof data.authenticated === 'boolean') return data.authenticated;
      return null;
    } catch (_) {
      return null;
    }
  }

  async function boot() {
    var pair = consumePairHash();
    var results = await Promise.all([
      fetchAuthStatus(),
      fetchHealth(),
    ]);
    var authed = results[0];
    state.booted = true;
    if (authed === true) {
      state.authenticated = true;
      hideLogin();
      syncInert();
      updateStatusPill();
      renderAll();
      await loadInitialState();
      if (!state.authenticated) return;
      schedulePoll();
      if (state.view === 'session' && permissionOverlay.hidden) focusComposer();
      return;
    }
    state.authenticated = false;
    bootView.hidden = true;
    showLogin(authed === null ? "Can't reach the TruongCode server. Check that you're on the same network, then try again." : '');
    if (pair.present) {
      if (pair.code.length === 6) {
        pinInput.value = pair.code;
        updateLoginControls();
        void submitPin(pair.code, { auto: true });
      } else {
        pinInput.value = pair.code;
        updateLoginControls();
        setLoginError('That pairing link is incomplete. Enter the 6-digit code shown in TruongCode → Settings → Server.');
        focusPinInput();
      }
    }
  }

  /* ============================================================ drawer events */

  function bindUi() {
    bindChatFind();
    bindQuestionUi();
    // Login
    pinInput.addEventListener('input', function () {
      var digits = pinInput.value.replace(/\D/g, '').slice(0, 6);
      if (pinInput.value !== digits) pinInput.value = digits;
      if (!loginError.hidden && Date.now() >= login.lockedUntil) hideLoginError();
      updateLoginControls();
    });
    pinInput.addEventListener('keydown', function (e) {
      if (e.key === 'Enter') {
        e.preventDefault();
        if (!pairBtn.disabled) void submitPin(pinInput.value);
      }
    });
    loginForm.addEventListener('submit', function (e) {
      e.preventDefault();
      if (!pairBtn.disabled) void submitPin(pinInput.value);
    });

    // Header / navigation
    [newSessionBtn, newSessionTopBtn, newSessionIconBtn].forEach(function (button) {
      bindTurnControl(button, function () { void createNewSession(); });
    });
    logoutBtn.addEventListener('click', function () { void handleLogout(); });
    homeBtn.addEventListener('click', openHome);
    sidebarBrandBtn.addEventListener('click', openHome);
    mobileBrandBtn.addEventListener('click', openHome);
    seeAllBtn.addEventListener('click', openHome);
    menuBtn.addEventListener('click', function () {
      if (state.drawerOpen) closeDrawer(true);
      else openDrawer();
    });
    drawerCloseBtn.addEventListener('click', function () { closeDrawer(true); });
    drawerScrim.addEventListener('click', function () { closeDrawer(true); });
    bindTurnControl(modeBuild, function () { void setMode('build'); });
    bindTurnControl(modePlan, function () { void setMode('plan'); });

    // Model picker
    modelChip.addEventListener('click', openModelSheet);
    modelCloseBtn.addEventListener('click', function () { closeModelSheet(true); });
    modelOverlay.addEventListener('click', function (e) {
      if (e.target === modelOverlay) closeModelSheet(true);
    });
    modelOverlay.addEventListener('input', function (event) {
      if (event.target !== modelSearch || modelOverlay.hidden) return;
      state.modelQuery = modelSearch.value || '';
      modelSearchClear.hidden = !state.modelQuery;
      state.modelListSig = null;
      clearModelError();
      renderModelList();
    }, true);
    modelSearchClear.addEventListener('click', function () {
      modelSearch.value = '';
      state.modelQuery = '';
      modelSearchClear.hidden = true;
      state.modelListSig = null;
      renderModelList();
      try {
        modelSearch.focus({ preventScroll: true });
      } catch (_) {}
    });

    // Reasoning picker
    variantChip.addEventListener('click', openVariantSheet);
    variantCloseBtn.addEventListener('click', function () { closeVariantSheet(true); });
    variantOverlay.addEventListener('click', function (e) {
      if (e.target === variantOverlay) closeVariantSheet(true);
    });

    // Rename dialog
    bindTurnControl(renameBtn, openRenameDialog);
    renameForm.addEventListener('submit', function (e) {
      e.preventDefault();
      void submitRename();
    });
    renameCloseBtn.addEventListener('click', function () { closeRenameDialog(true); });
    renameCancelBtn.addEventListener('click', function () { closeRenameDialog(true); });
    renameForm.addEventListener('input', function (e) {
      if (e.target === renameInput && !renameError.hidden) clearRenameError();
    }, true);
    renameForm.addEventListener('compositionstart', function (e) {
      if (e.target === renameInput) state.renameComposing = true;
    }, true);
    renameForm.addEventListener('compositionend', function (e) {
      if (e.target === renameInput) state.renameComposing = false;
    }, true);
    // Held Enter can follow focus from the opener or retry a failed save.
    // Space is an editing key in the title and an activation key on buttons.
    renameForm.addEventListener('keydown', function (e) {
      if (e.key === 'Enter' && (e.repeat || e.isComposing || e.keyCode === 229 || state.renameComposing)) {
        e.preventDefault();
      } else if (e.key === ' ' && e.repeat && e.target !== renameInput) {
        e.preventDefault();
      }
    }, true);
    renameOverlay.addEventListener('click', function (e) {
      if (e.target === renameOverlay) closeRenameDialog(true);
    });

    // Permission alertdialog
    permButtons.forEach(function (btn) {
      // A poll can replace the queue head between pointer-down and release.
      var pressedFor = null;
      btn.addEventListener('pointerdown', function () {
        pressedFor = state.permission;
      });
      btn.addEventListener('click', function (event) {
        var stale = pressedFor !== null && pressedFor !== state.permission;
        pressedFor = null;
        if (event.detail && stale) return;
        if (event.detail > 1 && chatHandoff(pendingPermissions()[0])) return;
        void submitPermission(btn.dataset.decision);
      });
    });
    permissionOverlay.addEventListener('click', function (e) {
      // The permission dialog is deliberately blocking: backdrop clicks do not dismiss it.
      if (e.target === permissionOverlay) e.preventDefault();
    });

    // A second tap on a Home row can hit Send in the destination chat.
    // Capture before navigation and arm only when it actually shows the chat.
    homePane.addEventListener('click', function (event) {
      if (state.view === 'home' && !state.actionInFlight && !overlayContainer() && plainTap(event) &&
          event.target instanceof window.Element && event.target.closest('button')) {
        state.dismissalTap = pendingTap('home', event);
      }
    }, true);

    [remoteApp, modelOverlay, variantOverlay, renameOverlay, questionOverlay].forEach(function (root) {
      root.addEventListener('click', guardDismissalTap, true);
      root.addEventListener('pointercancel', forgetDismissalTap, true);
      root.addEventListener('wheel', forgetDismissalTap, { capture: true, passive: true });
    });

    // Composer
    bindDraftControl(draftReview, reviewDraft);
    bindDraftControl(draftCombine, combineDraft);
    window.addEventListener('storage', function (event) {
      if (!state.draftKey || (event.key !== null && event.key !== DRAFT_PREFIX + state.draftKey)) return;
      if (state.draftPress) state.draftPress = { cancelled: true };
      checkStoredDraft();
    });
    window.addEventListener('focus', checkStoredDraft);
    // The form outlives the editor. Accept input only from the live field.
    composerForm.addEventListener('compositionstart', function (e) {
      if (e.target !== promptInput) return;
      state.promptComposing = true;
      updateSuggestions();
    }, true);
    composerForm.addEventListener('compositionend', function (e) {
      if (e.target !== promptInput) return;
      state.promptComposing = false;
      updateSuggestions();
    }, true);
    composerForm.addEventListener('beforeinput', protectPromptHistory, true);
    composerForm.addEventListener('input', function (e) {
      if (e.target !== promptInput || protectPromptHistory(e)) return;
      recordDraftEdit();
      autoGrowComposer();
      updateComposer();
    }, true);
    composerForm.addEventListener('keydown', function (e) {
      if (e.target !== promptInput) return;
      if (e.key === 'Enter' && !e.shiftKey && !e.altKey && !e.ctrlKey && !e.metaKey && !e.isComposing && e.keyCode !== 229) {
        e.preventDefault();
        if (!e.repeat && !sendBtn.disabled && !sendBtn.hidden) void sendPrompt();
      }
    }, true);
    composerForm.addEventListener('submit', function (e) {
      e.preventDefault();
      if (!sendBtn.disabled && !sendBtn.hidden) void sendPrompt();
    });
    sendBtn.addEventListener('pointerdown', rememberSendPress);
    sendBtn.addEventListener('pointercancel', cancelSendPress);
    window.addEventListener('blur', function () {
      cancelQuestionPress();
      cancelHomePress();
      forgetDismissalTap();
      cancelSuggestionPress();
      cancelSendPress();
      if (state.draftPress) state.draftPress = { cancelled: true };
    });
    sendBtn.addEventListener('keydown', function (e) {
      if (e.key === 'Escape') cancelSendPress();
      if (e.key !== 'Enter' && e.key !== ' ') return;
      if (e.repeat || e.isComposing || e.keyCode === 229) e.preventDefault();
      else rememberSendPress();
    });
    sendBtn.addEventListener('click', function (e) {
      e.preventDefault();
      var stale = staleSendPress();
      state.sendPress = null;
      if (!stale && !sendBtn.disabled && !sendBtn.hidden) void sendPrompt();
    });
    bindTurnControl(stopBtn, function () { void cancelPrompt(); });
    jumpLatest.addEventListener('click', function () {
      state.pinnedToBottom = true;
      scrollToBottom(true);
      updateJumpButton();
      try {
        transcriptScroll.focus({ preventScroll: true });
      } catch (_) {}
    });

    // Transcript code copy buttons
    transcriptEl.addEventListener('click', function (e) {
      var target = e.target instanceof Element ? e.target : null;
      if (!target) return;
      var copyBtn = target.closest('[data-copy-code]');
      if (copyBtn && transcriptEl.contains(copyBtn)) {
        var block = copyBtn.closest('.code-block');
        var codeNode = block ? block.querySelector('pre code') : null;
        var text = codeNode ? codeNode.textContent || '' : '';
        copyText(text).then(function (ok) {
          if (!copyBtn.isConnected) return;
          var label = copyBtn.querySelector('.code-copy-label');
          if (label) label.textContent = ok ? 'Copied' : 'Copy failed';
          copyBtn.classList.toggle('is-copied', !!ok);
          copyBtn.setAttribute('aria-label', ok ? 'Code copied' : 'Copy failed');
          showToast(ok ? 'Copied to clipboard' : 'Copy failed');
          announce(ok ? 'Code copied to clipboard.' : 'Copy failed.');
          window.setTimeout(function () {
            if (!copyBtn.isConnected) return;
            if (label) label.textContent = 'Copy';
            copyBtn.classList.remove('is-copied');
            copyBtn.setAttribute('aria-label', 'Copy code block');
          }, 1600);
        });
      }
    });

    // Observe the pane as well as the window. Composer growth and opening
    // a keyboard can change its height without a window resize event.
    if (window.ResizeObserver) new window.ResizeObserver(resizeTranscript).observe(transcriptScroll);
    ['wheel', 'pointerdown', 'touchstart', 'keydown'].forEach(function (name) {
      transcriptScroll.addEventListener(name, function () {
        if (state.jumpFrom !== null) interruptTranscriptJump();
        else if (state.scrollAdjusting) finishTranscriptScroll();
        else rememberTranscriptViewport();
      }, { passive: true });
    });
    transcriptScroll.addEventListener('scrollend', function (event) {
      if (event.target === transcriptScroll && state.jumpFrom !== null &&
          transcriptScroll.scrollTop !== state.jumpFrom) finishTranscriptScroll();
    });
    transcriptScroll.addEventListener(
      'scroll',
      function () {
        // Some engines emit a scroll from layout before ResizeObserver.
        if (state.scrollAdjusting || resizeTranscript()) return;
        evaluateScrollPosition();
      },
      { passive: true }
    );

    // Global keyboard handling for overlays (focus trap + Escape)
    document.addEventListener('keydown', onGlobalKeydown, true);

    // Visibility, connection and viewport events
    document.addEventListener('visibilitychange', function () {
      if (!state.authenticated) return;
      if (document.hidden) {
        closeChatFind(false);
        interruptTranscriptJump();
        state.transcriptViewport = null;
        cancelQuestionPress();
        questionAwaitingRefresh = true;
        syncQuestion();
        cancelHomePress();
        forgetDismissalTap();
        cancelSuggestionPress();
        closeDraftReview();
        renderDraftNotice();
        schedulePoll(HIDDEN_POLL_MS);
      } else {
        rememberTranscriptViewport();
        checkStoredDraft();
        schedulePoll(0);
      }
    });
    window.addEventListener('online', function () {
      if (!state.authenticated) return;
      announce('Network restored. Reconnecting…');
      schedulePoll(0);
    });
    window.addEventListener('offline', function () {
      if (!state.authenticated) return;
      state.pollFailures = Math.max(state.pollFailures, OFFLINE_AFTER_FAILURES);
      setConnection('offline');
    });
    window.addEventListener('resize', function () {
      if (scrollRaf) return;
      scrollRaf = window.requestAnimationFrame(function () {
        scrollRaf = 0;
        if (!isMobile() && state.drawerOpen) closeDrawer(false);
        syncInert();
        resizeTranscript();
      });
    });
  }

  function overlayContainer() {
    if (!permissionOverlay.hidden) return { root: permissionDialog, kind: 'permission' };
    if (!questionOverlay.hidden) return { root: questionSheet, kind: 'question' };
    if (!renameOverlay.hidden) return { root: renameDialog, kind: 'rename' };
    if (!variantOverlay.hidden) return { root: variantSheet, kind: 'variant' };
    if (!modelOverlay.hidden) return { root: modelSheet, kind: 'model' };
    if (state.drawerOpen) return { root: sidebar, kind: 'drawer' };
    return null;
  }

  function getFocusable(root) {
    if (!root) return [];
    var nodes = root.querySelectorAll(
      'a[href], button:not([disabled]), input:not([disabled]), textarea:not([disabled]), select:not([disabled]), summary, [tabindex]:not([tabindex="-1"])'
    );
    var out = [];
    for (var i = 0; i < nodes.length; i++) {
      var node = nodes[i];
      if (node.hasAttribute('hidden') || node.getAttribute('aria-hidden') === 'true' || node.closest('[hidden]')) continue;
      if (node.getClientRects().length === 0) continue;
      out.push(node);
    }
    return out;
  }

  function trapTab(e, root) {
    var list = getFocusable(root);
    if (!list.length) {
      e.preventDefault();
      try {
        root.focus({ preventScroll: true });
      } catch (_) {}
      return;
    }
    var first = list[0];
    var last = list[list.length - 1];
    var active = document.activeElement;
    var inside = !!active && root.contains(active);
    if (e.shiftKey) {
      if (!inside || active === first || active === root) {
        e.preventDefault();
        try {
          last.focus({ preventScroll: true });
        } catch (_) {}
      }
    } else if (!inside || active === last) {
      e.preventDefault();
      try {
        first.focus({ preventScroll: true });
      } catch (_) {}
    }
  }

  function onGlobalKeydown(e) {
    forgetDismissalTap();
    if (chatFind) chatFind.groupedHistory = null;
    if (chatFindKey(e)) return;
    // A held key can follow focus back to an opener or retry a rejected
    // choice. Only block activation on buttons so model search stays editable.
    if (e.repeat && (e.key === 'Enter' || e.key === ' ') && (!permissionOverlay.hidden ||
        e.target === menuBtn || e.target === drawerCloseBtn || e.target === modelChip || e.target === variantChip ||
        e.target === findBtn || (e.target.tagName === 'BUTTON' && findBar.contains(e.target)) ||
        (e.target.tagName === 'BUTTON' && (modelSheet.contains(e.target) || variantSheet.contains(e.target))))) {
      e.preventDefault();
      return;
    }
    if (!questionOverlay.hidden && (e.isComposing || e.keyCode === 229 || (questionReview && questionReview.composing))) return;
    if (e.key === 'Escape') {
      if (!permissionOverlay.hidden) {
        // A pending permission is blocking: Escape must not silently deny or dismiss it.
        e.preventDefault();
        return;
      }
      if (!questionOverlay.hidden) {
        e.preventDefault();
        if (!questionCloseBtn.disabled) closeQuestion(true, true);
        return;
      }
      if (!renameOverlay.hidden) {
        e.preventDefault();
        closeRenameDialog(true);
        return;
      }
      if (!variantOverlay.hidden) {
        e.preventDefault();
        closeVariantSheet(true);
        return;
      }
      if (!modelOverlay.hidden) {
        e.preventDefault();
        closeModelSheet(true);
        return;
      }
      if (state.drawerOpen) {
        e.preventDefault();
        closeDrawer(true);
        return;
      }
      if (state.draftReview) {
        e.preventDefault();
        closeDraftReview();
        draftReview.focus();
      }
      return;
    }
    if (e.key === 'Tab') {
      var overlay = overlayContainer();
      if (overlay) trapTab(e, overlay.root);
    }
  }

  /* ==================================================================== init */

  function init() {
    bindUi();
    updateLoginControls();
    syncInert();
    updateVersionLabels();
    void boot();
  }

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', init);
  } else {
    init();
  }
})();

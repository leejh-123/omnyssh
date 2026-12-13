import { derived, writable } from 'svelte/store';

// UI language. A UI preference like the sidebar's: persisted in tauri-plugin-store
// and mirrored to localStorage so the first paint is already in the right language.
// `t` is a store of a lookup function, so `$t('nav.dashboard')` is reactive and a
// language switch re-renders instantly without a reload.

export type Locale = 'en' | 'zh';

const en = {
  'nav.dashboard': 'Dashboard',
  'nav.snippets': 'Snippets',
  'nav.sftp': 'SFTP',
  'nav.terminal': 'Terminal',
  'sidebar.palette': 'Command palette',
  'sidebar.support': 'Support OmnySSH',
  'sidebar.settings': 'Settings',
  'sidebar.close': 'Close',
  'sidebar.assistant': 'AI assistant',
  'agent.needTerminal': 'Open a terminal tab first; the assistant runs commands inside one.',

  'status.ready': 'Ready',
  'status.host': 'host',
  'status.hosts': 'hosts',
  'status.online': 'online',
  'status.alert': 'alert',
  'status.offline': 'offline',
  'status.streamerOn': 'Streamer mode is on',

  'dashboard.search': 'Search hosts…',
  'dashboard.searchHosts': 'Search hosts',
  'dashboard.closeSearch': 'Close search',
  'dashboard.viewOptions': 'View options',
  'dashboard.groupByTag': 'Group by tag',
  'dashboard.refresh': 'Refresh metrics',

  'agent.answering': 'Answering…',
  'agent.stop': 'Stop',
  'agent.new': 'New',
  'agent.empty':
    'Ask about this server, or tell it what to do. It runs commands in the terminal on the left, so you see every step.',
  'agent.placeholder': 'Ask, or tell it what to run… (Enter to send, Shift+Enter for a new line)',
  'agent.send': 'Send',
  'agent.output': 'Output',
  'agent.configHint': 'Settings → Assistant',
  'agent.status.awaiting': 'waiting for you',
  'agent.status.running': 'running',
  'agent.status.ok': 'done',
  'agent.status.failed': 'failed',
  'agent.status.denied': 'denied',
  'agent.status.blocked': 'refused',
  'agent.allowOnce': 'Allow once',
  'agent.allowHost': 'Allow for this tab',
  'agent.deny': 'Deny',
  'agent.mode.readOnly': 'Read-only',
  'agent.mode.ask': 'Ask before changes',
  'agent.mode.auto': 'Auto',

  'settings.title': 'Settings',
  'settings.appearance': 'Appearance',
  'settings.language': 'Language',
  'settings.languageDesc': 'The language of the interface.',
  'settings.theme': 'Theme',
  'settings.themeDesc': 'Mirrors the sidebar toggle.',
  'settings.privacy': 'Privacy',
  'settings.streamer': 'Streamer mode',
  'settings.streamerDesc': 'Hides addresses on screen for demos and screen shares.',
  'settings.dashboard': 'Dashboard',
  'settings.refresh': 'Auto-refresh interval',
  'settings.refreshDesc': 'How often the dashboard forces a metric refresh.',
  'settings.window': 'Window',
  'settings.updates': 'Updates',
  'settings.checkOnStartup': 'Check for updates on startup',
  'settings.checkOnStartupDesc': 'Look for a newer release when the app launches.',
  'settings.manualCheck': 'Manual check',
  'settings.manualCheckDesc': 'Check GitHub for a newer release.',
  'settings.assistant': 'Assistant',
  'settings.enableAssistant': 'Enable the assistant',
  'settings.enableAssistantDesc': 'Adds a chat panel beside the terminal. It runs commands in that tab.',
  'settings.endpoint': 'Endpoint',
  'settings.model': 'Model',
  'settings.apiKey': 'API key',
  'settings.apiKeySaved': 'saved',
  'settings.apiKeyNotSet': 'not set',
  'settings.apiKeyKeep': 'Leave empty to keep the saved key',
  'settings.apiKeyHint':
    'Stored in ai.toml beside the app config (0600 on Linux/macOS). A local endpoint such as http://localhost:11434/v1 needs no key.',
  'settings.approval': 'Command approval',
  'settings.approvalDesc':
    'Read-only runs inspection commands only. Ask confirms anything that changes state.',
  'settings.rounds': 'Max tool rounds per turn',
  'settings.maxTokens': 'Max output tokens',
  'settings.maxTokensDesc': 'Cap on generated tokens per reply. 0 lets the provider decide.',
  'settings.contextLimit': 'Max context (tokens)',
  'settings.contextLimitDesc': 'Token budget for the conversation sent to the model; oldest turns drop first. 0 = unlimited (rough estimate).',
  'settings.reasoning': 'Thinking effort',
  'settings.reasoningDesc': 'Only sent to models that take an OpenAI-style reasoning_effort (e.g. o-series). Off omits it.',
  'settings.reasoning.off': 'Off',
  'settings.reasoning.low': 'Low',
  'settings.reasoning.medium': 'Medium',
  'settings.reasoning.high': 'High',
  'settings.timeout': 'Command timeout (seconds)',
  'settings.save': 'Save',
  'settings.test': 'Test connection',
  'settings.about': 'About',
  'settings.version': 'Version',
  'settings.loading': 'Loading…',
  'theme.light': 'Light',
  'theme.dark': 'Dark',
  'tray.minimize': 'Minimize to tray',
  'tray.minimizeDesc': 'Minimizing hides the window; the tray icon brings it back.',
  'tray.minimizeUnsupported': 'Not on Wayland, which never tells an app its window was minimized.',
  'tray.close': 'Close to tray',
  'tray.closeMac': 'Close to the menu bar',
  'tray.closeDesc':
    'Closing the window keeps OmnySSH running — terminals, transfers and tunnels stay connected. Quit from the icon.',
  'tray.askQuit': 'Ask before quitting',
  'tray.askQuitDesc': 'When terminals, transfers, tunnels or snippet runs are still open.',
  'tray.unavailable': 'This desktop has no system tray, so the window closes and minimizes as usual.',
  'tray.hidden': 'No icon in sight? Opening OmnySSH again brings the window back.',
  'updates.checkNow': 'Check now'
} as const;

export type TKey = keyof typeof en;
export type Dict = Record<TKey, string>;

const zh: Dict = {
  'nav.dashboard': '仪表盘',
  'nav.snippets': '命令片段',
  'nav.sftp': '文件传输',
  'nav.terminal': '终端',
  'sidebar.palette': '命令面板',
  'sidebar.support': '支持 OmnySSH',
  'sidebar.settings': '设置',
  'sidebar.close': '关闭',
  'sidebar.assistant': '助手',
  'agent.needTerminal': '请先打开一个终端标签；助手会在该终端里执行命令。',

  'status.ready': '就绪',
  'status.host': '台主机',
  'status.hosts': '台主机',
  'status.online': '在线',
  'status.alert': '告警',
  'status.offline': '离线',
  'status.streamerOn': '直播模式已开启',

  'dashboard.search': '搜索主机…',
  'dashboard.searchHosts': '搜索主机',
  'dashboard.closeSearch': '关闭搜索',
  'dashboard.viewOptions': '视图选项',
  'dashboard.groupByTag': '按标签分组',
  'dashboard.refresh': '刷新指标',

  'agent.answering': '正在回答…',
  'agent.stop': '停止',
  'agent.new': '新会话',
  'agent.empty': '问这台服务器的情况，或直接让它做事。命令会在左侧终端里执行，每一步你都能看到。',
  'agent.placeholder': '提问，或告诉它要运行什么…（回车发送，Shift+回车换行）',
  'agent.send': '发送',
  'agent.output': '输出',
  'agent.configHint': '设置 → 助手',
  'agent.status.awaiting': '等待你确认',
  'agent.status.running': '运行中',
  'agent.status.ok': '完成',
  'agent.status.failed': '失败',
  'agent.status.denied': '已拒绝',
  'agent.status.blocked': '已拦截',
  'agent.allowOnce': '允许一次',
  'agent.allowHost': '本标签内始终允许',
  'agent.deny': '拒绝',
  'agent.mode.readOnly': '只读',
  'agent.mode.ask': '改动前询问',
  'agent.mode.auto': '自动',

  'settings.title': '设置',
  'settings.appearance': '外观',
  'settings.language': '语言',
  'settings.languageDesc': '界面显示语言。',
  'settings.theme': '主题',
  'settings.themeDesc': '与侧栏的主题开关同步。',
  'settings.privacy': '隐私',
  'settings.streamer': '直播模式',
  'settings.streamerDesc': '演示或共享屏幕时隐藏界面上的地址。',
  'settings.dashboard': '仪表盘',
  'settings.refresh': '自动刷新间隔',
  'settings.refreshDesc': '仪表盘强制刷新指标的频率。',
  'settings.window': '窗口',
  'settings.updates': '更新',
  'settings.checkOnStartup': '启动时检查更新',
  'settings.checkOnStartupDesc': '应用启动时查找新版本。',
  'settings.manualCheck': '手动检查',
  'settings.manualCheckDesc': '到 GitHub 检查是否有新版本。',
  'settings.assistant': '助手',
  'settings.enableAssistant': '启用助手',
  'settings.enableAssistantDesc': '在终端旁增加对话面板，命令会在该标签的终端里执行。',
  'settings.endpoint': '接口地址',
  'settings.model': '模型',
  'settings.apiKey': 'API 密钥',
  'settings.apiKeySaved': '已保存',
  'settings.apiKeyNotSet': '未设置',
  'settings.apiKeyKeep': '留空则沿用已保存的密钥',
  'settings.apiKeyHint':
    '保存在应用配置目录的 ai.toml（Linux/macOS 权限 0600）。本地接口（如 http://localhost:11434/v1）无需密钥。',
  'settings.approval': '命令审批',
  'settings.approvalDesc': '只读只运行查看类命令；询问会在任何改动前请你确认。',
  'settings.rounds': '每轮最大工具调用次数',
  'settings.maxTokens': '最大输出 Tokens',
  'settings.maxTokensDesc': '单次回复最多生成的 token 数；0 交给服务端决定。',
  'settings.contextLimit': '最大上下文（Tokens）',
  'settings.contextLimitDesc': '每次发给模型的对话 token 预算，超出时从最早的整轮开始丢弃；0 = 不限制（按字符估算）。',
  'settings.reasoning': '思考强度',
  'settings.reasoningDesc': '仅发送给支持 OpenAI 风格 reasoning_effort 的模型（如 o 系列）；「关」则不发该字段。',
  'settings.reasoning.off': '关',
  'settings.reasoning.low': '低',
  'settings.reasoning.medium': '中',
  'settings.reasoning.high': '高',
  'settings.timeout': '命令超时（秒）',
  'settings.save': '保存',
  'settings.test': '测试连接',
  'settings.about': '关于',
  'settings.version': '版本',
  'settings.loading': '加载中…',
  'theme.light': '浅色',
  'theme.dark': '深色',
  'tray.minimize': '最小化到托盘',
  'tray.minimizeDesc': '最小化会隐藏窗口，点击托盘图标可恢复。',
  'tray.minimizeUnsupported': 'Wayland 下不可用：它不会告知应用窗口被最小化。',
  'tray.close': '关闭到托盘',
  'tray.closeMac': '关闭到菜单栏',
  'tray.closeDesc': '关闭窗口后 OmnySSH 继续运行，终端、传输和隧道保持连接；从图标退出。',
  'tray.askQuit': '退出前询问',
  'tray.askQuitDesc': '当仍有终端、传输、隧道或片段任务在运行时。',
  'tray.unavailable': '此桌面没有系统托盘，窗口按常规关闭和最小化。',
  'tray.hidden': '看不到图标？再启动一次 OmnySSH 即可找回窗口。',
  'updates.checkNow': '立即检查'
};

export const dictionary: Record<Locale, Dict> = { en, zh };

export const LOCALE_NAMES: Record<Locale, string> = { en: 'English', zh: '简体中文' };

const LOCAL_KEY = 'omnyssh-locale';
const STORE_FILE = 'settings.json';
const STORE_KEY = 'locale';

function mirrored(): Locale {
  try {
    return localStorage.getItem(LOCAL_KEY) === 'zh' ? 'zh' : 'en';
  } catch {
    return 'en';
  }
}

function mirrorLocal(locale: Locale): void {
  try {
    localStorage.setItem(LOCAL_KEY, locale);
  } catch {
    // localStorage unavailable: the store copy is canonical.
  }
}

async function persistStore(locale: Locale): Promise<void> {
  try {
    const { load } = await import('@tauri-apps/plugin-store');
    const store = await load(STORE_FILE);
    await store.set(STORE_KEY, locale);
    await store.save();
  } catch {
    // Not under Tauri (tests, vite preview): the localStorage mirror suffices.
  }
}

function createLocale() {
  const initial = mirrored();
  const { subscribe, set: setStore } = writable<Locale>(initial);
  let current: Locale = initial;
  let interacted = false;

  function apply(locale: Locale, user: boolean): void {
    current = locale;
    setStore(locale);
    mirrorLocal(locale);
    try {
      document.documentElement.lang = locale === 'zh' ? 'zh-CN' : 'en';
    } catch {
      // No DOM (tests): nothing to tag.
    }
    if (user) {
      interacted = true;
      void persistStore(locale);
    }
  }

  apply(initial, false);

  return {
    subscribe,
    set: (locale: Locale) => apply(locale, true),
    get: () => current,
    async hydrate(): Promise<void> {
      try {
        const { load } = await import('@tauri-apps/plugin-store');
        const store = await load(STORE_FILE);
        const saved = await store.get<string>(STORE_KEY);
        if (!interacted && (saved === 'zh' || saved === 'en')) apply(saved, false);
      } catch {
        // Store unreachable: keep the mirrored value.
      }
    }
  };
}

export const locale = createLocale();

/** Look up a key in the active language, falling back to English, then the key. */
export function translate(current: Locale, key: TKey): string {
  return dictionary[current][key] ?? dictionary.en[key] ?? key;
}

export const t = derived(locale, ($locale) => (key: TKey) => translate($locale, key));

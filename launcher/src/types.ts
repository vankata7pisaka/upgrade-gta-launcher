export type Values = Record<string, string>
export type Language =
  | 'en'
  | 'zh-CN'
  | 'zh-TW'
  | 'es'
  | 'pt-BR'
  | 'fr'
  | 'de'
  | 'ru'
  | 'it'
  | 'pl'
  | 'tr'
  | 'ko'
export type Tab = 'Play' | 'Setup' | 'Settings' | 'Mods' | 'Runtimes' | 'Console'
export type ProcessKind = 'play' | 'shaders' | 'profile'
export type SettingsTab = 'graphics' | 'upscaling' | 'keybinds' | 'game' | 'ui' | 'advanced'
export type SprintMode = 'click' | 'hold' | 'tap' | 'holda'
export type PromptStyle = 'auto' | 'keys' | 'xbox' | 'playstation'
export type AutoCenterMode = 'auto' | 'off' | 'on'
export type LogFilter = 'all' | 'game' | 'shaders'
export type PresetId = 'ember' | 'obsidian' | 'paper' | 'zinc' | 'chalk' | 'ink'
export type BackendPresetId = 'ember' | 'obsidian' | 'paper' | 'zinc' | 'chalk'

export interface Paths {
  gameDir: string
  larpExe: string
  dataDir: string
  cacheDir: string
  bindings: string
  shaderReplace: string
}

export interface LaunchOptions {
  engine: string
  console: string
  resolution: string
  skipIntro: boolean
  streamBudget: number | null
  cardBudget: number | null
  keptMipsMb: number | null
  ultimateEdition: boolean
  viceCityPack: boolean
  dlssPreset: string
  dlssInt8: string
  rt: string
  mipBias: number | null
  subrenderWorkers: number
  pipelineWorkers: number | null
  lazyPipelines: boolean
  perfOverlay: boolean
  perfOverlayStyle: string
  hidePipelineBanner: boolean
  autoMinimize: boolean
  gameLanguage: string
  overlayLanguage: string
  ultrawide: boolean
  allowTearing: boolean
  vsync: boolean
  asyncCompute: boolean
  weatherFix: boolean
  dsTriggers: boolean
  dsTriggerStrength: string
  dsLightbar: string
  dsHaptics: boolean
  dstorageCacheGb: number | null
  useMfgUnlocker: boolean
  mfgUnlocker: string
  diagnosticMode: boolean
  graphicsPreset: string
  graphicsOverride: boolean
  customEnv: Values
}

export interface Theme {
  preset: string
  colors: Values
}

export interface ScriptHookConfig {
  path: string
  enabled: boolean
}

export interface ModsConfig {
  enabled: boolean
  scriptHooks: ScriptHookConfig[]
}

export interface ModEntry {
  fileName: string
  name: string
  ext: string
  enabled: boolean
  size: number
  path: string
  hostedByVicehook: boolean
}

export interface ScriptHookEntry {
  name: string
  path: string
  folder: string
  enabled: boolean
  exists: boolean
  size: number
}

export interface ModsPayload {
  modsDir: string
  modsEnabled: boolean
  mods: ModEntry[]
  scriptHooks: ScriptHookEntry[]
}

/** Upgrade GT(a): online Story Co-op (MODS page). */
export interface CoopConfig {
  mode: 'off' | 'host' | 'join'
  name: string
  password: string
  host: string
  character: 'jason' | 'lucia'
  sameCharacter: boolean
  alone: boolean
}

export interface Config {
  paths: Paths
  launch: LaunchOptions
  theme: Theme
  mods: ModsConfig
  language: Language
  coop?: CoopConfig
}

export interface Definition {
  key: string
  label: string
  description: string
  choices: string[]
  defaultDetail: string | null
  advanced: boolean
  launchOnly: boolean
}

export interface TierSpec {
  id: string
  label: string
  rank: number
  minVramGb: number
  minRamGb: number
  console: string
  resolution: string
  upscalerMode: string
  frameGeneration: string
  textureDetail: string
}

export interface PresetApplyReply {
  config: Config
  settings: Values
}

export interface Bootstrap {
  appVersion: string
  config: Config
  configPath: string
  defaultLaunch: LaunchOptions
  definitions: Definition[]
  hardware: Hardware
  presets: TierSpec[]
  notice: string | null
}

/** Upgrade GT(a): what Play can start (`engine.rs`). */
export type EngineId = 'amd' | 'continued' | 'classic'

/** One setting of the AMD engine, and the values it can have. */
export interface EngineSetting {
  key: string
  label: string
  description: string
  choices: { value: string; label: string }[]
}

export interface EnginePage {
  /** The engines this card can run, the best first. */
  engines: EngineId[]
  /** Those of them Play has to fetch first. */
  missing: EngineId[]
  /** The AMD engine's. */
  settings: EngineSetting[]
  values: Values
}

export interface UpdateInfo {
  currentVersion: string
  latestVersion: string
  updateAvailable: boolean
  releaseName: string
  releaseUrl: string
  notes: string
  assetUrl: string | null
  assetSize: number | null
  checksumsUrl: string | null
  source?: string
}

export interface UpdateProgress {
  stage: string
  message: string
  bytes: number
  total: number | null
}

export interface Hardware {
  gpu: string | null
  vendorId: number | null
  vramBytes: number | null
  ramBytes: number | null
  amdDriver: string | null
  amdDriverOk: boolean
  minAmdDriver: string
  maxPreset: string
  logicalCores: number
  os: string
}

export interface ProcessStatus {
  kind: ProcessKind
  active: boolean
  message: string
  done: number | null
  total: number | null
  failed: boolean
}

export interface LogLine {
  source: string
  text: string
}

export interface StoredLogLine extends LogLine {
  category: 'game' | 'shaders'
  timestamp: string
}

export interface Package {
  id: string
  title: string
  detail: string
  folder: string
  status: 'Verified' | 'Installed' | 'Missing'
  missing: string[]
  mismatched: string[]
}

export interface RuntimeProgress {
  id: string
  message: string
  bytes: number
  total: number | null
}

export interface PathCheckState {
  state: 'ok' | 'missing' | 'optional' | 'error'
  detail: string
}

export interface ShaderStats {
  translated: number | null
  total: number | null
  cached: number | null
  pipelines: number | null
}

export interface LiveTelemetry {
  startedAt: number | null
  fps: number | null
  frameMs: number | null
}

export interface Bindings {
  sensitivity: number
  nativeAim: boolean
  aimSensitivity: number
  invertY: boolean
  menuMouse: boolean
  prompts: PromptStyle
  keyboardDriving: boolean
  vehicleAutoCenter: AutoCenterMode
  nativeActions: boolean
  wheelWeaponSwitch: boolean
  sprintMode: SprintMode
  keys: Record<string, string[]>
}

export interface BindingsPayload {
  path: string
  exists: boolean
  bindings: Bindings
}

export interface SetupCheck {
  id: string
  title: string
  status: 'ok' | 'warn' | 'bad' | 'info'
  detail: string
  fix?: string | null
  admin: boolean
  reboot: boolean
}

export interface SaveSource {
  dataDir: string
  label: string
  slots: number
  newest: number
}

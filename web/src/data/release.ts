export const version = '0.7.4', date = '1 January 2027'
const github = `https://github.com/promtuz/promtuz/releases/download/v${version}/`
type File = { name: string; url: string; size: number; sha: string; for: string; fits: string }
export type System = { id: 'android' | 'mac' | 'windows' | 'linux'; name: string; needs: string; shape: 'phone' | 'laptop' | 'window' | 'tower'; note?: string; files: File[]; steps: string[] }
// ponytail: the computer files still come from GitHub, our own server only has the Android ones so far
export const systems: System[] = [
  { id: 'android', name: 'Android', needs: 'Android 8 or later', shape: 'phone', files: [
    { name: 'promtuz-0.7.4~42.apk', for: 'Most phones and tablets', fits: 'Any phone from the last few years', url: 'https://apt.promtuz.dev/apk/release/arm64-v8a/promtuz-0.7.4~42.apk', size: 55648031, sha: '25145be60b9b82b58f86a274fc8248c93b561bc99ade64fe17c4e3cedad500d1' },
    { name: 'promtuz-0.7.4~42.apk', for: 'Intel and AMD', fits: 'Emulators, and a few Chromebooks', url: 'https://apt.promtuz.dev/apk/release/x86_64/promtuz-0.7.4~42.apk', size: 61562650, sha: 'ee7892fa52ce6954350a36c39915ae2fcc11a1a947c370845b2307844ae5f4a7' } ],
    steps: ['Open the file when it has downloaded.', 'Android asks whether your browser may install apps. Allow it.', 'Promtuz keeps itself up to date from then on.'] },
  { id: 'mac', name: 'Mac', needs: 'macOS 12 or later, Apple silicon', shape: 'laptop', note: 'Preview', files: [
    { name: 'Promtuz-0.7.4-macOS-arm64.dmg', for: 'Mac', fits: 'Any Mac with an M chip', url: github + 'Promtuz-0.7.4-macOS-arm64.dmg', size: 36633088, sha: '43ba3908c56784ff4f464b7be00a5810d82632a924dbc8ecc044a85d7bf2d9f2' } ],
    steps: ['Open the file and drag Promtuz into Applications.', 'The first time, macOS stops it, because Apple hasn’t checked it yet.', 'Allow it in System Settings, under Privacy & Security.'] },
  { id: 'windows', name: 'Windows', needs: '64-bit Windows', shape: 'window', note: 'Preview', files: [
    { name: 'Promtuz-Setup-0.7.4.exe', for: 'Installer', fits: 'Adds Promtuz to the Start menu', url: github + 'Promtuz-Setup-0.7.4.exe', size: 26259835, sha: '59321d12847f3c8208e79fd7a6934567ce4f3bdb7bc001f352e27283b3863232' },
    { name: 'Promtuz-0.7.4-windows-x86_64.zip', for: 'Portable', fits: 'Unzip it and run it from any folder', url: github + 'Promtuz-0.7.4-windows-x86_64.zip', size: 36093082, sha: '7d197543fe425088608f29c242aeb752c31f365dcdffea58a96e0bf7018b836f' } ],
    steps: ['Run the installer.', 'Windows may say it doesn’t know the app yet. Choose More info, then Run anyway.', 'This is our newest version, so it has been tested the least.'] },
  { id: 'linux', name: 'Linux', needs: 'x86-64', shape: 'tower', note: 'Preview', files: [
    { name: 'Promtuz-0.7.4-linux-x86_64.tar.gz', for: 'Linux', fits: 'Runs from any folder', url: github + 'Promtuz-0.7.4-linux-x86_64.tar.gz', size: 42410894, sha: '4a23a8b96d841bb588dac30f00258c4bfc3145c81e47d0601dcc0034a0f222a4' } ],
    steps: ['Unpack the archive.', 'Start Promtuz from the folder.'] },
]

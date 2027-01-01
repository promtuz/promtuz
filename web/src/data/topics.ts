export type Topic = { name: string; line: string; slug: string }
export const topics: { part: string; list: Topic[] }[] = [
  { part: 'Talking', list: [
    { slug: 'messages', name: 'How a message gets there', line: 'Online, asleep, without signal, or with relays down.' },
    { slug: 'groups', name: 'Groups', line: 'How everyone gets the same keys, and what happens when someone leaves.' },
    { slug: 'files', name: 'Files in pieces', line: 'Why a big file never has to start over.' },
    { slug: 'direct', name: 'Straight across', line: 'When two devices can skip the relays.' },
    { slug: 'strangers', name: 'Strangers', line: 'What someone you don’t know can and can’t do.' } ] },
  { part: 'Yours alone', list: [
    { slug: 'key', name: 'You are a key', line: 'No number, no SIM. Twenty-four words bring you back.' },
    { slug: 'locks', name: 'Two locks', line: 'Why every chat is locked in two different ways.' },
    { slug: 'hidden', name: 'Locked and hidden chats', line: 'For when someone else holds your phone.' },
    { slug: 'devices', name: 'All your devices', line: 'Up to ten, and how one is cut off.' },
    { slug: 'backups', name: 'Backups', line: 'A copy that only you can open.' } ] },
  { part: 'The network', list: [
    { slug: 'relays', name: 'Relays', line: 'Who runs them, and how they find each other.' },
    { slug: 'notifications', name: 'Notifications', line: 'Waking a phone without saying why.' },
    { slug: 'limits', name: 'What we can’t hide', line: 'The things a relay does see.' },
    { slug: 'next', name: 'What’s next', line: 'Calls, an open network, and more devices.' } ] },
]
export const order = topics.flatMap(t => t.list)

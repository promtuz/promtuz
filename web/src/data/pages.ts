export type Part = { title: string; text?: string; list?: string[][]; points?: string[][] }
/** The words of a topic. What is drawn, and the steps under it, are in `topics/`. */
export type Words = { title: string; about: string; lead: string; parts: Part[]; deep: string[][] }
export const pages: Record<string, Words> = {
  messages: {
    title: 'How a message gets there',
    about: 'What happens to a message between your phone and your friend’s, in five different situations.',
    lead: 'You press send, and your friend’s phone is off, in a tunnel, or on the other side of the world. Here is what happens in between.',
    parts: [
      { title: 'Who sees what', text: 'The message is locked on your phone and opened on your friend’s. Everyone in between handles noise, but they do learn a few things from passing it on.', list: [
        ['Your phone', 'Everything you wrote'],
        ['Your relay', 'Noise, which two accounts it’s between, when it was sent, and your IP address'],
        ['The three nearest relays', 'Noise, which two accounts it’s between, and when it was sent'],
        ['The gateway', 'That a phone should wake up. On Android, the knock goes through Google’s push service'],
        ['Your friend’s phone', 'Everything you wrote'],
      ] },
      { title: 'Where the limits are', points: [
        ['Thirty days.', 'A relay deletes a message that nobody has collected after that. Your own copy stays on your phone.'],
        ['Three copies need three relays.', 'In a smaller network there are fewer. One relay is enough to send messages, but then there’s no spare.'],
        ['Relays need our approval.', 'Each one joins with a certificate from us, which keeps strangers’ servers out. It also means this part isn’t decentralized yet.'],
      ] },
    ],
    deep: [
      ['What is the circle?', 'A distributed hash table. Relays and accounts both have long numbers, and the distance between two of them is measured with XOR. The circle is a picture of that, not a map. The three relays closest to an account are its homes.'],
      ['When is a message safely sent?', 'When your relay has written it to its disk. It then keeps its own copy until two of the three homes have one, or your friend does. If no relay answers, your phone tries again, and after a few failed tries it marks the message so that you can send it again.'],
      ['What locks it?', 'MLS, an open standard for group encryption (RFC 9420), with keys made by X25519 and ML-KEM-768 together. The second one is there for the day when quantum computers can break the first.'],
      ['Why QUIC?', 'It connects in fewer round trips than TCP with TLS, and one lost packet doesn’t hold up everything behind it. Where UDP is blocked, the same traffic goes through TLS over TCP.'],
    ],
  },
  groups: {
    title: 'Groups',
    about: 'How a group shares one key, and what happens when someone joins, leaves, or two people change it at once.',
    lead: 'Up to 256 people, and no server that knows what the group is called. The members keep it together themselves.',
    parts: [
      { title: 'Who can do what', list: [
        ['Members', 'Write, add people, and leave. An admin can limit writing and adding'],
        ['Admins', 'Also remove people, and change the name and picture. They can let members do that last part'],
        ['Owners', 'Also choose who’s an admin or an owner'],
      ] },
      { title: 'Where the limits are', points: [
        ['Relays know who’s in it.', 'To deliver a message they need the accounts it’s for. They see a number for the group, but not its name, its picture or what’s written.'],
        ['A contact can add you.', 'If someone you’ve accepted as a contact adds you to a group, you’re in it without being asked. You can leave at any time. Strangers can’t add you.'],
        ['Read is read.', 'Removing someone keeps them out of what comes next. It can’t take back what they’ve already seen.'],
      ] },
    ],
    deep: [
      ['How does a whole group share one key?', 'With MLS, an open standard (RFC 9420). The members’ keys sit in a tree, so a change costs about as much as the tree is high, and not one message per person.'],
      ['What exactly happens when two changes collide?', 'Each device compares the rank of who made the change, and then the fingerprint of the change itself. The higher role wins, and between equals the lower fingerprint does. Everyone gets the same answer.'],
      ['Why does one device do most of the changing?', 'To keep collisions rare, one admin’s device usually makes the changes for everybody and others send it their requests. If it’s gone, another admin takes over.'],
      ['What about messages that arrive late?', 'Devices keep the keys of the last three versions of the group for a while, so that a message sent just before a change can still be opened.'],
    ],
  },
  files: {
    title: 'Files in pieces',
    about: 'How a big file travels from device to device, and why it never has to start over.',
    lead: 'A two-hour video over hotel Wi-Fi shouldn’t start from zero because someone opened a door.',
    parts: [
      { title: 'What goes how', list: [
        ['Messages and voice', 'Through the relays, so they arrive even if you’ve gone offline'],
        ['Photos', 'A good-looking smaller version goes the same way, unless you send the original'],
        ['Videos, files and originals', 'From device to device, in pieces. A small preview arrives with the message'],
      ] },
      { title: 'Where the limits are', points: [
        ['Someone has to be there.', 'We don’t keep files on servers. If your device is off and nobody in the group can help, the download waits for you.'],
        ['Seven days, unless you change it.', 'Your device keeps what you’ve sent for a week, or for a month if you choose that. After that the file may no longer be available to fetch.'],
        ['Originals carry more.', 'An original photo can include the place where it was taken. The smaller version doesn’t.'],
      ] },
    ],
    deep: [
      ['What is a fingerprint?', 'A BLAKE3 hash, a short number worked out from the contents. If a single bit of the piece changes, so does the number. The list of them is itself fingerprinted, and that’s what your message carries.'],
      ['Is a file locked like a message?', 'In a different way. The line between the two devices is encrypted from end to end, and both prove who they are with a certificate signed by their account’s key. If a relay has to carry the line, it sees noise.'],
      ['Do several people send at the same time?', 'No. Your device asks the sender first, and then up to three others, one after the other.'],
      ['How large can a file be?', 'We set no limit of our own. The format ends at 64 GB.'],
    ],
  },
  direct: {
    title: 'Straight across',
    about: 'When two devices can talk directly, and when they can’t or shouldn’t.',
    lead: 'Messages always go through relays, so that they can wait for you. Big files don’t have to, and take the short way where there is one.',
    parts: [
      { title: 'Who gets a direct line', list: [
        ['Your own devices', 'Always, if the network lets them'],
        ['Your contacts', 'Yes, unless you turn it off'],
        ['Others in a group', 'No. Files between you go through a relay, so they don’t learn your address'],
        ['Strangers', 'No'],
      ] },
      { title: 'Where the limits are', points: [
        ['Your address shows.', 'A direct line can’t exist without both sides knowing where to send. If that matters to you, use a relay.'],
        ['The switch is in the desktop app.', 'Android follows it if the two are linked, but doesn’t have a switch of its own yet.'],
        ['Relays are slower.', 'They share their connection with everybody, so each person gets a limited speed.'],
      ] },
    ],
    deep: [
      ['What is the knocking called?', 'Hole punching. A router lets in answers to something you sent. If both sides send at the same moment, each router takes the other’s packet for an answer.'],
      ['How do they know it’s really the other device?', 'Each side shows a certificate signed by its account’s key, and it’s tied to this one connection. Someone in the middle can’t reuse it.'],
      ['Why begin with a relay at all?', 'So that the file starts moving straight away. When a direct way opens, the transfer moves over to it.'],
    ],
  },
  strangers: {
    title: 'Strangers',
    about: 'What someone you don’t know can do on Promtuz, and what they can’t.',
    lead: 'If everyone with your phone number can write to you, sooner or later everyone does. Here, nobody has a number to dial.',
    parts: [
      { title: 'What they get', list: [
        ['From your contact card', 'Your name and your key, and a way to send you one request'],
        ['While you haven’t answered', 'Nothing. No receipts, no typing, no online status, no picture'],
        ['If you decline or block', 'The word “declined”, in both cases'],
      ] },
      { title: 'Where the limits are', points: [
        ['A card doesn’t expire.', 'Anyone who gets hold of your contact card can send you a request, also years later. An invitation stops after ten minutes.'],
        ['Invitations work more than once.', 'In those ten minutes, several people can use the same code. Show it to the ones you mean.'],
        ['Blocking isn’t global.', 'It closes your chat with that person. In a group you’re both in, you’re still both in it.'],
      ] },
    ],
    deep: [
      ['What stops spam?', 'Mostly that there’s no list of people to go through. On top of that, no more than 100 requests can be waiting, and relays limit how much one sender can leave for you.'],
      ['Can I switch requests off?', 'Yes. In the privacy settings, choose that only your contacts can write to you. Requests from others are then refused.'],
      ['What’s in an invitation?', 'Your key, your name, a number for this invitation, and the time it ends, all signed by you. It sits behind the # of the link, a part browsers don’t send to the website.'],
    ],
  },
  key: {
    title: 'You are a key',
    about: 'An account without a phone number, an email or a SIM card: what it is, and how you get it back.',
    lead: 'Elsewhere, your account is a row in somebody’s database, tied to a number that somebody else gave you. Here, it’s something you hold.',
    parts: [
      { title: 'What that changes', list: [
        ['Changing your number', 'Changes nothing, because we never had it'],
        ['Losing your SIM', 'Changes nothing either. Nobody can take over your account with a new one'],
        ['Our servers vanish', 'You’re still you. Your account was never on them'],
        ['Forgetting your words', 'Is your problem alone, and that’s the price'],
      ] },
      { title: 'Where the limits are', points: [
        ['Nobody can reset it.', 'There’s no “forgot password”. If you lose your devices and your words, the account is gone, and we can’t do anything about it.'],
        ['Whoever has the words is you.', 'They can’t be changed, so an account whose words have leaked can’t be saved. Keep them on paper, and never type them into a website.'],
        ['Android keeps a spare.', 'So that a new phone is easy, Android can carry a copy of your key with Google’s backup. That only happens if the copy is encrypted in a way that Google can’t read, and you can switch it off.'],
        ['Words alone bring back you.', 'Your contacts and chats come from a backup. That’s a file of its own.'],
      ] },
    ],
    deep: [
      ['What kind of key is it?', 'An Ed25519 key pair. The 24 words are the secret half itself, written with the same word list that many wallets use (BIP39).'],
      ['Where is it kept?', 'In the safe your system has for this: the Keystore on Android, the Keychain on a Mac, the credential store on Windows, and the keyring on Linux. Where there’s a security chip we can use, it’s sealed with that as well.'],
      ['How can I check a contact on Android?', 'Not yet. The picture to compare is only in the desktop app for now.'],
      ['Can I have two accounts?', 'Each installation holds one. A second device can hold another.'],
    ],
  },
  locks: {
    title: 'Two locks',
    about: 'Why every chat is locked in two different ways, and what happens to the keys.',
    lead: 'Messages you send today may be recorded today, and opened in twenty years. So they’re locked for twenty years from now.',
    parts: [
      { title: 'What is used', list: [
        ['Agreeing on a key', 'X25519 and ML-KEM-768, mixed together'],
        ['Locking a message', 'ChaCha20-Poly1305'],
        ['Signing it', 'Ed25519'],
        ['Keeping a group in step', 'MLS, an open standard'],
        ['On the way to a relay', 'TLS 1.3 over QUIC, around everything above'],
      ] },
      { title: 'Where the limits are', points: [
        ['Signatures have one lock.', 'A quantum computer could one day fake a signature. That wouldn’t open old messages, but signing needs a second lock too before such computers exist.'],
        ['A phone in the wrong hands.', 'Locks protect messages on their way. Someone who holds your unlocked phone can read it like you do. Locked chats help with that.'],
        ['On Android, your phone does the rest.', 'The desktop app encrypts everything it stores. On Android, chats that you haven’t locked rely on the encryption of the phone itself.'],
        ['Nobody has checked us yet.', 'The parts we use are well known, but how we’ve put them together hasn’t been through an independent audit. The code is open to anyone who wants to look.'],
      ] },
    ],
    deep: [
      ['What is MLS?', 'Messaging Layer Security, published as RFC 9420. It’s a way for a group of devices to agree on keys, and to change them when someone joins or leaves. A chat between two people is a small group here.'],
      ['Why not only the new lock?', 'Because it’s new. ML-KEM became a standard in 2024, and if someone finds a flaw in it, X25519 is still there. It costs about a kilobyte to have both.'],
      ['Are old chats covered?', 'Chats from before this was added move over once both sides have an app that knows it. Groups move when an owner’s main device is online.'],
      ['Do relays see how long my message is?', 'Only roughly. Texts are padded in steps of 256 bytes, so a short answer and a slightly longer one look the same.'],
    ],
  },
  hidden: {
    title: 'Locked and hidden chats',
    about: 'How single chats get their own code, and how one can disappear from the list.',
    lead: 'Encryption doesn’t help when someone borrows your phone to make a call. This does.',
    parts: [
      { title: 'The difference', list: [
        ['Locked', 'In the list, without a preview. Opens with its code'],
        ['Hidden', 'Not in the list. Typing its code into the search finds it'],
        ['Notifications', 'None, unless you allow them. Then they only say “New message”'],
        ['On your other devices', 'Locked there as well, but what was written before isn’t copied over'],
      ] },
      { title: 'Where the limits are', points: [
        ['There’s one trace.', 'The privacy settings have a list of chats you can reset if you forget a code, and a hidden chat is in it. It gives no name, but shows that there is one. You can forbid resetting when you lock the chat.'],
        ['Hiding is for two.', 'Groups can be locked, but not hidden.'],
        ['A short code is a weak one.', 'It has to have six characters. Someone who copies your phone’s storage can try many, and a longer code makes that hopeless.'],
        ['The other side isn’t locked.', 'Your code protects your device. Your friend sees the chat as they always did.'],
      ] },
    ],
    deep: [
      ['What does the code do?', 'It goes through Argon2id, which is slow on purpose, and the result opens the chat’s own key. Without it the messages are just noise in the database.'],
      ['Is it in my backup?', 'Yes, still locked. After you restore, the same code opens it.'],
      ['Can I lock the whole app?', 'Not yet. It’s on our list.'],
    ],
  },
  devices: {
    title: 'All your devices',
    about: 'How a phone and a computer share one account, and how you cut one off.',
    lead: 'The same account on up to ten devices. None of them needs your phone to be on.',
    parts: [
      { title: 'Main and linked', list: [
        ['Main device', 'Holds your account’s key. Shows your 24 words, adds, renames and removes devices'],
        ['Linked device', 'Writes, reads, sends files, all on its own. It never gets the account’s key'],
      ] },
      { title: 'Where the limits are', points: [
        ['There’s one main device.', 'You can’t hand the role over in settings. The way to do it is to type your 24 words on the other device.'],
        ['Removing isn’t erasing.', 'A removed device gets nothing new, but we can’t reach into it. Its chats are deleted when someone taps the button that it then shows.'],
        ['Locked chats start empty.', 'The history of locked and hidden chats isn’t copied to a new device, only the fact that they’re locked.'],
        ['Relays know your devices.', 'They keep the list of them, with the names, so they know where to deliver.'],
      ] },
    ],
    deep: [
      ['How do friends know a device is mine?', 'Your main device signs a list of your devices with your account’s key. Anyone who has your contact can check that signature.'],
      ['What if the copy is interrupted?', 'It’s sent in locked pieces, and carries on with the next one. Newer chats come first, so you can begin while the older ones arrive.'],
      ['Is a linked device less secure?', 'It’s as private for reading, and less powerful. Whoever takes it can read what’s on it, but can’t add devices or take over the account.'],
    ],
  },
  backups: {
    title: 'Backups',
    about: 'What a backup holds, where it goes, and why only you can open it.',
    lead: 'A backup that the company can open is a copy for the company. This one is for you.',
    parts: [
      { title: 'What’s in it', list: [
        ['Yes', 'Contacts, chats, reactions, settings, stickers, and your profile'],
        ['Yes, still locked', 'Locked and hidden chats'],
        ['Some', 'Pictures that came with messages, the newest first, up to 16 MB'],
        ['No', 'Videos, files and original photos'],
      ] },
      { title: 'Where the limits are', points: [
        ['It’s as old as it is.', 'A copy is made about once a day if something has changed. What came after that isn’t in it.'],
        ['Without your words it’s closed.', 'For you as well. Write them down before you need them.'],
        ['Other devices are signed out.', 'Restoring makes the new device your main one. Link the others again.'],
        ['A group needs a hand.', 'Someone who’s able to change the group has to come online before you’re back in. If you were its only admin, this doesn’t work yet.'],
      ] },
    ],
    deep: [
      ['How is it locked?', 'With XChaCha20-Poly1305, and a key derived from your account’s key. That’s why the 24 words are enough to open it.'],
      ['Where is it on Android?', 'In the app’s own storage, which Android includes in the backup of your phone if you have that turned on. You can also save a copy anywhere yourself.'],
      ['And on a computer?', 'In a folder that you choose. The app suggests your cloud folder if you have one.'],
    ],
  },
  relays: {
    title: 'Relays',
    about: 'The computers that pass messages on: who runs them, how they share the work, and what happens when one fails.',
    lead: 'A relay is a small program that passes on noise, and keeps it for people who are away. There are several, so that none of them matters too much.',
    parts: [
      { title: 'What a relay keeps', list: [
        ['Waiting messages', 'Locked, and for 30 days at most. Deleted once you have them'],
        ['Your public keys', 'So that people can start a chat with you while you’re offline'],
        ['Your devices', 'Which ones belong to your account, and what they’re called'],
        ['When you were last online', 'And who’s allowed to know'],
      ] },
      { title: 'Where the limits are', points: [
        ['We decide who joins.', 'A relay needs a certificate from us. That keeps bad ones out, but it also makes us a gatekeeper, and we’d like not to be.'],
        ['There’s a list to start from.', 'Apps and relays ask a small server of ours which relays exist. It’s a part that everyone depends on.'],
        ['Lost copies aren’t remade.', 'If one of your three relays disappears for good, its copy does too. The other two are what protects you.'],
        ['A relay can misbehave.', 'It can delay or drop what passes through. It can’t read messages, and it can’t write one in your friend’s name.'],
      ] },
    ],
    deep: [
      ['How do relays find each other?', 'With a distributed hash table in the style of Kademlia. Every relay knows some others, more of those nearby and fewer far away, and asks its way from one to the next.'],
      ['How much can wait for me?', 'Up to 16,384 messages or 32 MB, whichever comes first. One sender can’t fill more than a quarter of that.'],
      ['Can I run one?', 'The program is open, and there’s a guide in the source code. To join our network it needs our signature.'],
      ['How many are needed?', 'One is enough to send messages. From three on, there are spares.'],
    ],
  },
  notifications: {
    title: 'Notifications',
    about: 'How a sleeping phone finds out about a message without anyone telling it what’s in there.',
    lead: 'A phone in your pocket is asleep, and only Google may wake it. So we make sure that Google has very little to tell.',
    parts: [
      { title: 'What’s in the knock', list: [
        ['The text', 'No'],
        ['The sender', 'No'],
        ['How many messages', 'No'],
        ['That something is there', 'Yes. And for a call, that it’s a call'],
      ] },
      { title: 'Where the limits are', points: [
        ['Google knows the rhythm.', 'It sees that Promtuz woke your phone, and when. It can’t tell why.'],
        ['Two servers could compare notes.', 'A relay knows your account and the code, the gateway knows the code and your push address. If both worked together, they could join the two.'],
        ['No Google, no knock.', 'On a phone without Google’s services, messages arrive while the app is connected. We don’t have another way to wake it yet.'],
      ] },
    ],
    deep: [
      ['What is the random code?', 'A key that your phone makes up when you install the app. It has nothing to do with your account, and a new installation gets a new one.'],
      ['How long does the gateway remember it?', 'Thirty days after your phone last renewed it.'],
      ['What’s on my lock screen?', 'You choose. In the desktop app that’s the message, only the name, or neither. On Android you can turn previews off, and then it says “New message”.'],
    ],
  },
  limits: {
    title: 'What we can’t hide',
    about: 'The things that relays and others can see, even though your messages are locked.',
    lead: 'Anyone who tells you that an app hides everything is selling something. This is what can be seen, and by whom.',
    parts: [
      { title: 'Who can see what', list: [
        ['A relay', 'Which accounts write to each other, when, and roughly how much. Your IP address while you’re connected. That you’re typing'],
        ['The list of relays', 'Your IP address, when your app asks for it'],
        ['The gateway', 'A random code, your push address, and when your phone was woken'],
        ['Google, on Android', 'That Promtuz woke your phone, and when'],
        ['Your contacts', 'Your IP address, if you let devices connect directly'],
        ['Your internet provider', 'That you use something like Promtuz, not with whom'],
      ] },
      { title: 'What we’d like to fix', points: [
        ['The sender on the envelope.', 'A relay could deliver a message without knowing who it’s from. Ours does know, for now.'],
        ['Typing.', 'It’s signed, but not locked. It should be.'],
        ['Your IP address.', 'There’s no built-in support for a proxy or for Tor yet. A VPN for your whole device works.'],
      ] },
      { title: 'What nobody can fix', text: 'Your friend can take a screenshot, and someone can look over your shoulder. An app can’t know who’s holding the phone.' },
    ],
    deep: [
      ['Does a relay keep logs?', 'It writes down problems, and some of those lines contain an IP address or the beginning of an account’s number. It doesn’t keep a record of every message.'],
      ['Why does an account’s number matter?', 'It isn’t your name, and nothing connects it to you by itself. But it stays the same, so a relay that watches for long can see which numbers belong together.'],
      ['Who can see when I was online?', 'The people you allow in the privacy settings. Relays know, because they’re the ones who tell them.'],
    ],
  },
  next: {
    title: 'What’s next',
    about: 'What we’re working on, what’s waiting, and what we don’t know how to do yet.',
    lead: 'Promtuz is in beta. These are things that aren’t there, in the order we think about them. There are no dates, because we’d get them wrong.',
    parts: [
      { title: 'Smaller things', list: [
        ['Disappearing messages', 'Planned'],
        ['Folders and an archive', 'Planned'],
        ['A lock for the whole app', 'Planned'],
        ['Connecting through a proxy', 'Planned'],
        ['Choosing your own relays', 'Planned'],
        ['Other languages', 'Planned'],
        ['Group calls', 'Written down, not started'],
      ] },
      { title: 'What we don’t promise', points: [
        ['That all of it happens.', 'Some of these will turn out to be a bad idea. We’d rather drop one than ship it half done.'],
        ['That nothing changes.', 'Until version 1.0, things can move, break and look different. Your messages and your account stay yours through all of it.'],
      ] },
    ],
    deep: [
      ['How can I tell what has changed?', 'The newest changes are on the Download page, and every release has its notes.'],
      ['Can I help?', 'Yes. The source code is open, and a clear report of something broken is worth as much as a fix.'],
    ],
  },
}

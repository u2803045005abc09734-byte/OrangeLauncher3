# Orange Client Privacy Policy

Last updated: 11 December 2026

This explains which data Orange Client uses and where it goes. Orange Client is a hobby project run by the OrangeCommunity. In short: your game data stays on your computer, the online features use your Minecraft name and UUID, and there is no advertising, no analytics and no selling of data.

## 1. What stays on your computer

Instances, worlds, settings, mod files and the accounts you have signed in with are stored on your computer, by default in `%APPDATA%\OrangeCommunity\OrangeClient` (or the folder you chose in the settings). Sign-in tokens stay there too. They are only sent to Microsoft and Mojang and, once per session, to the Orange API as described below.

## 2. Signing in

You sign in through Microsoft's official sign-in. Microsoft, Xbox and Mojang process your data under their own privacy policies. Orange Client never sees your Microsoft password.

## 3. The Orange API (our server)

When you use the online features (friends, parties, capes and the Orange Client badge), the launcher or the in-game mod talks to the Orange API. It is hosted by Render.

What we store:

- Your Minecraft UUID and player name. They come from Mojang's profile service and are updated when your name changes.
- A hashed session token (we cannot read the token itself) and when it expires.
- Friend requests and friendships you create.
- The cape image you publish or choose, whether it is listed in the community gallery, and when it last changed.
- When Orange Client last reported that you are playing. The game sends this about every 30 seconds, and you count as online for about 90 seconds after the last report. It is used to show your badge and cape to other Orange Client players.

Your Minecraft access token is sent to the Orange API only to ask Mojang who you are. It is never stored.

Who can see what:

- Other Orange Client players can see your badge and your cape, and friends see you in their friend list.
- Capes you publish to the community gallery are visible to everyone together with your Minecraft name and UUID. Capes you only choose to use are not listed, but they can be loaded by anyone who knows your UUID.

Like any web server, the host processes the IP addresses of requests in its technical logs, and the Orange API keeps IP addresses briefly in memory to limit abuse. We use your data only to run these features. We do not sell it, use it for advertising or build profiles.

## 4. Other services the launcher contacts

Depending on what you do, the launcher contacts:

- Microsoft, Xbox and Mojang: sign-in, game files, skins and profiles.
- Modrinth and CurseForge: search, project information and downloads of mods and packs.
- GitHub: the Orange Client mod bundle and its updates.
- Microsoft and other Java vendors: downloads of Java.
- Public data servers of the OneLauncher project: lists of mods that are known to cause problems, and version information. No account data is sent there.
- mclo.gs: only when you choose to upload a game log.
- Discord: if you turn on Rich Presence, the launcher tells your local Discord app what you are playing. Nothing is sent to us.

These services see your IP address and the usual request data, like any website. Their own privacy policies apply.

## 5. Crash reports and analytics

Orange Client has no analytics and no advertising, and it does not send crash reports on its own.

## 6. Your choices and rights

- You can sign out and remove accounts in the launcher at any time. Deleting the launcher's data folder removes everything stored on your computer.
- You can ask us to delete your data on the Orange API (your account, friends, capes and tokens). Open an issue at https://github.com/u2803045005abc09734-byte/OrangeLauncher3/issues and tell us your Minecraft name. Please do not post private information.
- If data protection law such as the GDPR applies to you, you have the right to access, correct and delete your data, to restrict or object to its processing, to receive it in a portable format and to complain to your data protection authority. We process your data to provide the features you ask for (Art. 6(1)(b) GDPR) and to keep the service secure (Art. 6(1)(f) GDPR).
- Orange Client is not meant for children under 13, or under the age your country requires for consent. If you think a child has used the online features, tell us and we will delete the data.

## 7. Changes

When this policy changes in a way that matters, the launcher asks you to accept it again.

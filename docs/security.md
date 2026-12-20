# Security

Routerbot is deny-by-default.

Private chats use either the configured chat ID or the sender ID. Groups require
a separate [group policy](configuration.md#telegram-groups). Each authorized
person can use every enabled command, including reboot and file deletion.
Only enable `all_members` in a trusted group where you control invitations.
New members gain the same access automatically. Everyone in the group can see
commands and responses, including torrent names, URLs and status information.
Never post credentials or private tracker links in a shared chat.

Dangerous actions require confirmation. Device reboot and all torrent removals use single-use Telegram inline confirmations that are bound to the
requesting chat and user and expire after two minutes. Confirmation state is kept
in memory and is discarded when Routerbot restarts. The default removal prompt offers deletion of local files.
Choosing to keep files can only lower the impact of that pending action.
An explicit `--keep-data` prompt cannot be upgraded to deletion.

Routerbot must not expose arbitrary shell execution through chat input.

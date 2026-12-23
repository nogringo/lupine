# Lupine protocol, v1 (draft)

Event kinds 3540 and 3541 are provisional. `crates/lupine-core` implements everything below.

## Conventions

- Hex is lowercase. Base64 is RFC 4648 standard alphabet with padding.
- Integers are big-endian. `||` is concatenation.
- `HKDF(ikm, info)` is HKDF-SHA256 with no salt and a 32-byte output.
- `HMAC(key, data)` is HMAC-SHA256.
- `padme(n)` is the Padmé function (Nikitin et al., PETS 2019); `padme(n) = n` for `n < 2`.
- `NIP44(key, plaintext)` is the base64 NIP-44 v2 payload of `plaintext`, computed with `key` as the conversation key and a random nonce.

## Envelope

External chunk tables use this format:

```
envelope = 0x01 || nonce (24 bytes) || ciphertext || tag (16 bytes)
```

The cipher is XChaCha20-Poly1305 (libsodium's `crypto_aead_xchacha20poly1305_ietf`). Each use below defines the key, the nonce and the associated data (AAD). Readers reject any first byte other than `0x01`.

## Keys

| Key | Definition |
|---|---|
| `drive_secret` | 32 bytes, the secp256k1 secret key of the drive pubkey |
| `metadata_key` | `HKDF(drive_secret, "lupine/v1/drive/metadata")` |
| `wrap_key` | `HKDF(metadata_key, "lupine/v1/wrap" \|\| pubkey)`, one per gift wrap, where `pubkey` is the wrap's 32-byte signing pubkey |
| `file_root` | 32 random bytes per file, stored in its versions |
| `file_enc` | `HKDF(file_root, "lupine/v1/file/enc")` |
| `file_mac` | `HKDF(file_root, "lupine/v1/file/mac")` |
| `file_nonce` | `HKDF(file_root, "lupine/v1/file/nonce")` |
| `file_table` | `HKDF(file_root, "lupine/v1/file/table")` |

## Drive descriptor: kind 3540

Regular event signed by the user's identity key. One is written when the drive is created, renamed or rotated.

- No tags.
- `content`: NIP-44 v2 encryption, to the author's own pubkey, of:

```json
{
  "v": 1,
  "id": "<16 random bytes, hex>",
  "epoch": 0,
  "secret": "<drive_secret, hex>",
  "name": "Lupine"
}
```

`id` identifies the drive for its whole life. `epoch` counts its key rotations, from 0: the drive pubkey changes with each epoch.

Among descriptors with the same `id`, the current one has the highest `epoch`, then the latest `created_at`. The client that publishes a new descriptor deletes the older ones with NIP-09.

Descriptors go to the user's write relays (NIP-65) and to the drive relays. The write relays are those that the user's latest kind 10002 marks `write` or leaves unmarked. A user who publishes no kind 10002 keeps descriptors on `wss://relay.primal.net` and `wss://relay.ditto.pub`, so that every client looks in the same place. A device keeps the descriptor event it read and republishes it, unchanged, to any of these relays that lacks it. The descriptor is lost only if every relay and every device loses it.

Deleting a drive ends with a NIP-09 deletion (kind 5) of its descriptors.

### Recovery key

Clients offer to export a recovery key: the bech32 encoding, with the prefix `lupine`, of a TLV list built as in NIP-19 (one byte of type, one byte of length, then the value):

| Type | Value |
|---|---|
| 0 | `drive_secret`, 32 bytes |
| 1 | `id`, 16 bytes |
| 2 | `epoch`, 4 bytes |
| 3 | A drive relay URL, ASCII. Repeated for each relay |

Importing it restores the drive without any descriptor: the client reads the versions from the relays it lists, then publishes a descriptor if none carries this `id` and `epoch`. A recovery key gives full access to the drive, like a device. A rotation makes the recovery keys exported before it useless, so clients then offer a new one.

### Key rotation

Rotation replaces the drive key, for example after a device is lost. The rotating client:

1. generates a new `drive_secret`, checks with BUD-06 that every server takes uploads from the new key, then signs with the user's key a descriptor with the same `id`, the next `epoch` and the new secret, and the deletion of the older descriptors. It keeps both events, so the steps that follow need only the drive keys and resume after a crash;
2. publishes the new key's kinds 10050 and 10063, with the same relays and servers. It goes no further unless a drive relay and one of the user's write relays accept each;
3. asks every server that mirrors (BUD-13) to keep each referenced blob for the new key, with a mirror request (`POST /<sha256>`) whose source is that server's own URL for the blob, so no bytes leave the device. Servers that do not mirror keep the blobs under the old key only;
4. wraps every version it keeps again for the new pubkey, later formats included, and sends the wraps to every drive relay. The plaintext does not change, padding included, so version ids and `epoch` fields stay as they were;
5. once no drive relay lacks a new wrap, publishes the new descriptor to the user's write relays and to the drive relays, then the deletion of the older ones. From then on the rotation can only be finished;
6. publishes, with the old key, a NIP-62 request to vanish that names the drive relays and the user's write relays;
7. deletes, with the old key, every wrap addressed to the old pubkey, only on the drive relays that serve the request to vanish when asked afterwards. A relay may honor the request without keeping it, and deletions there would reach devices still on the old key without it.

NIP-59 has relays delete the `kind:1059` events whose `p` tag matches the signer of a request to vanish, so relays that honor NIP-62 delete the old key's wraps at step 6 already.

A client that finds a request to vanish signed by its drive key stops: a rotation retired the key. During a sync it asks each relay for one after it lists the drive deletions and before it applies them, and while following it asks every relay before it applies a batch that holds a deletion, so the deletions of step 7 never reach its tree. A relay that does not answer in full counts as failed, not as holding none. It needs the user's key, or a new recovery key, to read the new descriptor. It then syncs the new key, and wraps again for it the versions it holds that no new wrap carries and that no version under the new key dominates, such as changes it had not sent. It retires the old key too, as in steps 6 and 7.

A version never reuses the `file_root` of a version it replaces from an earlier epoch: the first edit of each file after a rotation uploads it whole, under a new key.

Rotation locks out a device that can no longer decrypt with the user's key, such as one whose NIP-46 session was revoked. A device that holds the user's nsec reads the new descriptor like the others. Content written before the rotation stays readable to the old key, which could have downloaded it already. Blossom does not define who owns a blob, so whether the old key can still delete blobs, and whether the new one can, depends on each server. Paid relays and servers must allow the new pubkey.

## Drive relays and servers

The drive key publishes them with existing kinds:

- kind 10050 (NIP-17): the relays that store the drive's versions. NIP-17 asks relays to serve gift wraps only to their `p`-tagged recipient, after NIP-42 AUTH, so only the drive can download its versions.
- kind 10063 (BUD-03): the Blossom servers. Every blob is stored on all of them.

Both go to the drive relays and to the user's write relays (NIP-65), where a new device finds the descriptor. A client publishes them before the descriptor, and publishes the descriptor only once one of the user's write relays accepted each: a relay may take events from the user and refuse them from the drive key, which it does not know, and a drive whose lists are missing there cannot be opened from another device.

To change them, a client publishes new ones, to the drive relays of both lists and to the user's write relays. Clients look for them at each sync of the drive relays and apply, for each kind, the latest one by `created_at`. A user relay may miss a change, and a new device would then only know the relays the drive left: each device republishes the latest lists, unchanged, to any of these relays that lacks them. It holds no user key, so it answers NIP-42 AUTH there with the drive key. A user relay that takes no event from the drive key keeps the old lists until the user allows that key.

- A new relay gets the drive's wraps from the sync, which sends each relay those it lacks.
- When the server list changes, a client copies every blob that the versions it holds reference to each server of the new list that lacks it, as it does before publishing a version: a mirror request (BUD-13) or a download and an upload. Until no blob is left behind, it keeps reading, and copying, from the servers the drive left. Blobs stay on those servers.

## Node versions

Every change to a node (creation, edit, rename, move, deletion) publishes a new version, which is never replaced. A version travels in an event shaped like a NIP-59 gift wrap:

- `kind`: 1059.
- `pubkey`: a fresh random key for every event, which signs it.
- `tags`: exactly `[["p", <drive pubkey>]]`.
- `created_at`: a random time within the last two days, as NIP-17 recommends.
- `content`: `NIP44(wrap_key, plaintext)`, with the `wrap_key` of this event's `pubkey`.

The plaintext is the version JSON followed by spaces (0x20) up to 896 bytes, which JSON allows. NIP-44 pads the seal of the shortest NIP-17 message to 896 bytes, so no version is smaller than a one-word DM. The plaintext, padding included, must fit in 65,535 bytes, the NIP-44 limit.

There is no seal or rumor inside. Anyone can publish a gift wrap to the drive pubkey, but only holders of `metadata_key` can produce a payload that passes the NIP-44 MAC. Readers verify the event's signature and ignore every wrap that fails to decrypt. Since `wrap_key` depends on the signing key, a payload decrypts only in the wrap it was made for. Nobody can move it into another wrap without the drive keys, so every copy a relay can hold is a wrap that a deletion can name.

A version's id is the SHA-256 of its decrypted plaintext, padding included. The same version can travel in several wraps, when a device retries a publication or a rotation wraps it again. Readers deduplicate versions by id.

### Version JSON

| Field | Type | Present | Meaning |
|---|---|---|---|
| `v` | number | always | `1` |
| `node` | hex | always | Node id: 16 random bytes, fixed for the life of the node |
| `type` | string | always | `file`, `folder`, `share` or `deleted` |
| `epoch` | number | always | Drive epoch the version was written in |
| `time` | number | always | When the version was written, in Unix milliseconds |
| `device` | hex | always | Id of the device that wrote the version |
| `vv` | object | always | Version vector, see below |
| `parent` | hex | optional | Parent node id. Absent at the drive root. A share's is its file |
| `name` | string | always | 1 to 255 UTF-8 bytes in NFC, not `.` or `..`, no `/` or NUL |
| `created`, `modified` | number | optional | File times, in Unix milliseconds |
| `file` | object | file only | See below |
| `share` | object | share only | See [Share links](#share-links) |

A node keeps its type until it is deleted. A `deleted` version is a tombstone: it keeps the `parent` and `name` the node had, so the node can be restored, and has no `file` or `share`. Readers ignore unknown fields.

A device id is 16 random bytes, generated once per install. Two installs never share one: an install cloned or restored from a backup generates a new id. Each part of an install that writes versions on its own, such as an app, its File Provider extension and its folder sync, has an id of its own: a device writes each version after seeing its last one.

Each device numbers the versions it writes, across all nodes. A new version takes the greater of the previous number plus one and the current Unix time in milliseconds, so a device that lost its counter does not reuse a number.

`vv` maps device ids to sequence numbers. Its entry for `device` is the version's own number. Every other entry is the highest number of that device among the versions this one replaces, directly or not.

Writers normalize names to NFC. Readers normalize them too, so a name written otherwise still compares right. Clients must map names to their local file system safely. For example, Windows also forbids `\`, `:` and a few reserved names.

### File object

| Field | Type | Meaning |
|---|---|---|
| `key` | base64 | `file_root` |
| `size` | number | Plaintext size in bytes |
| `chunk_size` | number | Power of two, from 65,536 to 67,108,864 |
| `chunks` | base64 | Inline chunk table, when it has at most 64 entries |
| `table` | hex | Blob address of the chunk table otherwise |

Exactly one of `chunks` and `table` is present.

### Heads and conflicts

`seq(V)` is `V.vv[V.device]`, and a missing entry counts as 0.

- Version V dominates version W of the same node when V's writer had seen W and W's writer had not seen V: `V.vv[W.device] >= seq(W)` and `W.vv[V.device] < seq(V)`. Dominance does not need the versions in between, so it still holds after compaction.
- A head is a version that no other version of the node dominates. A version that arrives late, or comes back after compaction, changes nothing when a head dominates it.
- A new version replaces the heads its writer knows, usually one. Its `vv` merges theirs, keeping the highest number for each device, then adds its own number under `device`.
- One head: it is the state of the node.
- Several heads: concurrent edits. The winning head is the most recent live head (greatest `time`, then lowest version id), or the most recent tombstone when every head is one. Every client shows the winner, so all devices agree, and an edit wins over a concurrent deletion.
- Heads that differ only in `epoch`, `time`, `device` and `vv` are not a conflict: the next version replaces them all.
- Otherwise a client resolves the conflict, after a full sync of every drive relay, with a version that replaces every head and keeps the winner's state. Each live head whose `file` differs from the winner's becomes a conflict copy, a new file next to the winner:
  - node id: the first 16 bytes of `SHA-256("lupine/v1/conflict" || version id)`, with the id of that head;
  - `name`: the head's name with ` (conflict YYYY-MM-DD)` before its extension, the date of the head's `time` in UTC;
  - `parent`: the winner's; `file`: the head's.

Two devices that resolve the same conflict create the same copies, and their versions differ only in `time`, `device` and `vv`.

### Tree

A node's parent and name are those of its winning head. Shares are not in the tree: the rules skip them, and a live share never revives its file. Clients then apply these rules, in order, so they all show the same tree:

1. Deleted parents. A live node whose parent's winning head is a tombstone revives that parent as a folder, with the name and parent its tombstone kept, and so on up the tree. An edit or a move into a folder deleted at the same time thus wins over the deletion.
2. Missing parents. A node whose parent is unknown, or is not a folder, waits: the parent may only be late. Once the client has synced every drive relay, it shows the node at the drive root.
3. Cycles. When parents form a loop, the node of the loop whose winning head is the most recent (greatest `time`, then lowest version id) goes to the drive root.
4. Names. Two live nodes of a folder collide when their names are equal after NFC normalization and Unicode default case folding, so that case-insensitive file systems can hold the tree. The node with the lowest id keeps its name. The others, in order of node id, take the first free name among `<stem> (2)<ext>`, `<stem> (3)<ext>` and so on.

The extension of a name starts at its last `.`, unless that `.` is the first character. When a suffix makes a name longer than 255 bytes, the stem is cut at a character boundary. An extension too long to leave room for the suffix counts as part of the stem.

Rules 1, 3 and 4 show a state that no version holds. After a full sync of every drive relay, the first client that applies one publishes it: a folder version that dominates the tombstone, a move to the root, a rename. Clients that publish the same repair at the same time produce versions that differ only in `time`, `device` and `vv`. Nodes that rule 2 shows at the root are not repaired: their parent may still arrive, so they keep their parent and name. A node that needs a repair and a conflict resolution gets one version that does both.

Deleting a folder publishes a tombstone for every node under it, deepest first, and the folder's own last, so a deletion cut short never revives a folder.

### Compaction

A superseded version stays for the history window, a client setting. Once a version that dominates it is older than the window, by `time`, the drive key deletes every wrap carrying it. A node whose heads are all tombstones, the latest older than the tombstone lifetime of 365 days, loses its tombstones too.

Deletions are NIP-09 kind 5 events signed by the drive key:

- one `e` tag per wrap id, and a `["k", "1059"]` tag;
- split to stay under relay size limits.

NIP-59 has relays delete the `kind:1059` events whose `p` tag matches the signer of a deletion, so the drive, as recipient, deletes its own wraps. Deletions name wrap ids: version ids are never published, so a relay could not match them. Relays keep deletion requests, as NIP-09 asks: about 70 bytes per deleted wrap, against 1.7 KB for a small wrap.

A device that comes back within the tombstone lifetime learns about every deletion from the tombstones. A node the client knew that has no version left on the drive relays was deleted before that.

### Deletions and repair

- Clients ignore every wrap that a drive deletion names, and apply drive deletions only once they checked that their drive key did not vanish (see [Key rotation](#key-rotation)).
- A client looks for a drive deletion, with `{"kinds": [5], "authors": [<drive pubkey>], "#e": [<wrap ids>]}`, before it trusts a wrap that some drive relays lack, or a version older than the tombstone lifetime of a node it does not know. Without this, a relay that missed a deletion could bring back a node deleted more than a year ago. For the nodes a client knows, version vectors already set old versions aside.
- When drive relays disagree on a wrap, the client sends the deletion that names it to the relays that still hold it, or, when there is none, the wrap to the relays that lack it.
- Anyone can send gift wraps to the drive pubkey, which is public. The drive deletes the ones that fail to decrypt like its own wraps, and clients skip their ids until the relays have deleted them. A wrap that decrypts but holds a version the client cannot read, such as a later format, is kept and ignored.

## File content

A file is cut into chunks, one blob each. A chunk is encrypted as a run of 64 KiB segments that each carry their own tag, so a reader can fetch and verify any part of a blob on its own.

### Chunks

- Chunk `i` covers bytes `[i * chunk_size, min((i + 1) * chunk_size, size))`. An empty file has no chunks.
- The plaintext of each chunk is its bytes. The last chunk is zero-padded to `min(chunk_size, max(4096, padme(length)))`.
- `mac_i = HMAC(file_mac, i (u64) || unpadded plaintext of chunk i)`. A client re-uploading a file with the same key and chunk size keeps the blob of every chunk whose MAC did not change. Keys are not reused across a key rotation.

### Segments

- The padded plaintext is split into segments of 65,536 bytes; the last one may be shorter.
- `prefix_i` is the first 19 bytes of `HMAC(file_nonce, mac_i)`.
- Segment `j` is encrypted with XChaCha20-Poly1305, key `file_enc`, `nonce = prefix_i || j (u32) || last` where `last` is `0x01` for the blob's last segment and `0x00` otherwise, and `AAD = "lupine/v1/segment" || i (u64)`.
- `blob_i` is, for each segment in order, its ciphertext followed by its 16-byte tag. There is no header: segment `j` starts at byte `j * 65,552`. The Blossom address is `SHA-256(blob_i)`.

Encryption is deterministic: the same plaintext at the same position gives the same blob, so a chunk re-encrypted after a crash produces no orphan blob. A nonce only ever encrypts one plaintext, since `mac_i` covers both the position and the plaintext.

### Chunk table

- For each chunk in order: `SHA-256(blob_i)` (32 bytes) followed by `mac_i` (32 bytes).
- An external table is stored as a blob: an envelope with key `file_table`, the first 24 bytes of `HMAC(file_nonce, "lupine/v1/table" || table)` as nonce, and `AAD = "lupine/v1/table"`. Like a chunk, a table sealed again gives the same blob.

### Reading

- A reader that needs a whole chunk fetches the blob, checks its SHA-256 and decrypts every segment.
- A reader that needs part of a chunk fetches only the byte range of the segments involved, and each segment authenticates itself.
- In both cases the reader then drops the padding, using `size`.

## Blossom

- Upload with `PUT /<sha256>` (BUD-13), falling back to `PUT /upload` (BUD-02) when `OPTIONS /<sha256>` does not advertise `PUT` (BUD-01 feature discovery), with `Content-Type: application/octet-stream`. Servers that only host media refuse this type, so a drive needs servers that store arbitrary blobs.
- A server that advertises `POST /<sha256>` (BUD-13) may get a blob by mirroring it from another drive server rather than by an upload. Either way the client checks the blob descriptor's `sha256`.
- A client uploads every blob of a version to every server before publishing it. Right before publishing, it checks with `HEAD /<sha256>` (BUD-01) that each blob the version references is still on every server, and uploads the missing ones: another device may have collected a blob that this version reuses.
- Partial reads use `GET /<sha256>` with a `Range` header (BUD-01). When a server ignores `Range` and returns the whole blob, the client keeps the part it needs. A `206` answer that shows no `Content-Range`, as a browser shows it when the server does not expose that header, counts as the range asked for: segments authenticate their position, so another range fails to decrypt.
- Authorization (BUD-11): kind 24242 signed by the drive key, with a `t` tag, the `x` tag of the blob, a `server` tag holding the server's host name, and a short expiration. Uploads, mirrors and deletions always carry a token; reads carry one once a server answers `401`. An upload token may carry several `x` tags.
- Deletion is `DELETE /<sha256>` (BUD-12). A `404` counts as deleted.
- A client deletes a blob (BUD-12) from every drive server once no version it holds has referenced it for 30 days, counted from the first full sync that found it unreferenced. It checks again right after a full sync of every drive relay, before deleting it. A version references its chunks, its chunk table and the chunks the table lists. A blob that no version ever referenced, from an upload whose version was never published, is deleted by the device that uploaded it, 30 days after the upload. The servers the drive left keep their blobs.
- A client that holds a version it cannot read, such as a later format, deletes no blob: that version may reference any. Neither does a client that cannot read a chunk table for now. A table on no server, or that no server serves intact, lists nothing a reader could use.

## Share links

A share link gives a file to anyone who holds it, without an account or the drive keys. It names a mailbox on relays, not the file: the drive posts what the link shows there, as NIP-59 gift wraps, and stopping the link closes the mailbox.

```
link: reader key, owner pubkey, relays
  └─ gift wraps p-tagged to the reader pubkey, on those relays
       └─ seal signed by the owner key
            └─ manifest: name, servers, file object
                 └─ blobs, read as a device reads them
```

### Keys and link

| Key | Definition |
|---|---|
| reader key | A random secp256k1 key per link. The link carries its secret. Its pubkey is the `p` tag of the link's wraps, and readers answer NIP-42 AUTH with it |
| owner key | A random secp256k1 key per link. Only the drive holds its secret; the link carries its pubkey. It seals the manifests, so only the drive decides what a link shows |

Neither depends on the drive key: relays cannot tie a link to the drive, and a key rotation keeps every link.

A link is a URL whose fragment is the base64url encoding (RFC 4648, section 5), without padding, of a TLV list built as for the recovery key. Browsers never send the fragment to the web server. The web app serves its links at `/s/`.

| Type | Value |
|---|---|
| 0 | Reader secret key, 32 bytes |
| 1 | Owner public key, 32 bytes |
| 2 | A relay URL, ASCII. Repeated for each relay |

Clients leave out relay URLs longer than 255 bytes. Readers ignore unknown types, and reject a link without both keys or without a relay.

### Manifest

What a link shows at a given time. It travels as a NIP-59 gift wrap from the owner key to the reader key:

- rumor: kind 3541, `pubkey` the owner key, `content` the manifest JSON;
- seal: kind 13, signed by the owner key;
- wrap: kind 1059, signed by a fresh random key, `p` tag the reader pubkey, `created_at` random within the last two days. A live manifest of a link that expires adds a NIP-40 `expiration` tag with that time, so that relays may drop it.

| Field | Type | Present | Meaning |
|---|---|---|---|
| `v` | number | always | `1` |
| `time` | number | always | Unix milliseconds |
| `name` | string | live | The file's name |
| `servers` | array | live | Blossom server URLs, in BUD-03 order, then those the drive is leaving |
| `file` | object | live | The file object of the shared file's winning head, as in [node versions](#file-object) |
| `expires` | number | optional | Unix seconds, after which readers refuse the link |
| `revoked` | boolean | revoked | `true` in the manifest that stops a link, which has no other fields but `v` and `time` |

Readers ignore unknown fields. To read a link:

1. Connect to every relay of the link, answer AUTH with the reader key, and list `{"kinds": [1059], "#p": [<reader pubkey>]}`.
2. Unwrap each wrap with the reader key. Keep the rumors of kind 3541 that the owner key sealed: anyone who has the link can post to its mailbox.
3. A revoked manifest on any relay stops the link, whatever its time. Otherwise the manifest with the greatest `time`, then the lowest rumor id, is the link's state, unless it has expired.
4. Read the file as [Reading](#reading) describes, from `servers`. A reader holds no key to sign with: a server that asks it for authorization gets a BUD-11 token from a throwaway key, which the server may refuse.

### Share nodes

The drive keeps each link as a node of type `share`, so every device lists it, shows it again and maintains it, and history, compaction and key rotation treat it as any node. Its `parent` is the shared file, its `name` the link's label (`Link` when the user gives none), its `created` when the link was made, and its `share` object holds:

| Field | Type | Meaning |
|---|---|---|
| `reader` | hex | Reader secret key |
| `owner` | hex | Owner secret key |
| `relays` | array | The relays the link names |
| `expires` | number, optional | Unix seconds |

A share is live while its winning head is not a tombstone, its file is live and it has not expired. A share's tombstone keeps no key.

### Lifecycle

- Creating: generate both keys and publish a first manifest to every drive relay. Keep the relays that accept it and serve it back to the reader key after AUTH, and fail when none does: some relays take gift wraps only for their members. Then write the share node, with those relays.
- Following: once it has synced every drive relay, a device reads the manifest of each live share. When its `name`, `file`, `servers` or `expires` differ from the shared file's winning head, the drive's servers and the share, or when there is none, it publishes a new one. A device asks a link's relays again only once that state changed since it last looked, and once a day.
- Publishing a manifest deletes the other wraps to the reader key, older manifests and what others posted, with a NIP-09 deletion signed by the reader key that names their wrap ids. NIP-59 has relays delete the `kind:1059` events whose `p` tag matches the signer of a deletion. A revoked manifest is never deleted, and no device publishes after one: a device that missed a stop cannot undo it.
- Stopping: Stop sharing, an expiry and the deletion of the file end a share the same way. The device publishes a revoked manifest, without an `expiration` tag, then writes a tombstone of the share node. A device that finds a revoked manifest for a live share, from a stop cut short, writes the tombstone. When a file is deleted, the first device that finds a live share of it after a full sync stops it.

A stopped link no longer opens for whoever has not opened it, nor for a reader who kept nothing. A reader who kept the file, or its key and chunk table, keeps them: the blobs stay readable until the file changes and blob collection deletes them. Anyone who has the link can break it for everyone, by deleting its wraps as their recipient, but cannot change what it shows. A relay can hide the latest manifest; readers take the latest across all the link's relays, and a revoked one from any of them.

The manifest carries `file_root`, which later versions of the file keep until a key rotation. Their new chunks stay out of reach of whoever kept a manifest: their segment nonces derive from MACs that only their chunk table lists.

## What servers learn

Relays see gift wraps addressed to the drive pubkey, like NIP-17 direct messages: signed by throwaway keys, with random timestamps, and served only to the drive by relays that follow NIP-17. They can count the wraps, see when they arrive and see deletions. They cannot read them or tell which wraps belong to the same node.

Size alone does not set a version apart from a DM, since none is smaller than a one-word message. The distribution still differs: most versions have exactly that size.

Blossom servers see the number and sizes of blobs: only the last chunk of a file is not full-size, and its size is bucketed. Range requests also show which parts of a blob are read, and the blobs a new version keeps show which chunks of a file changed. Nobody sees names, folder structure or content.

Traffic analysis can still single out a drive: a pubkey without a profile that receives thousands of wraps in bursts, and blobs of exactly 8 MiB plus 2,048 bytes.

The descriptor reveals that an npub has a Lupine drive, not which one. The drive's kinds 10050 and 10063 also go to the user's relays, so those relays can guess from timing that the two pubkeys are linked.

A link's manifests are gift wraps to a random pubkey from random keys, like any direct message: only timing and the publishing device's address tie them to the drive. Each opening is an AUTH as the reader key, from the reader's address, so relays can count openings per link. The Blossom servers see the reader fetch the blobs, and the web server that serves the link's page sees the visit, not the fragment.

## What apps and devices can do

Any app the user lets decrypt with their key, through a NIP-46 bunker or a NIP-07 extension, can read the descriptor, and with it the whole drive. A signer decrypts NIP-44 payloads without knowing what they hold, so no per-kind permission protects the descriptor: only apps the user trusts with the drive should get NIP-44 decryption.

A device or a recovery key that holds the drive secret can read, write and delete everything: wraps through deletions as their recipient, blobs through BUD-12. Key rotation takes this power back, within the limits it states.

A share link reads its file as the drive last showed it, and nothing else of the drive.

**Oxide** is an open source game server compatible with the Clone Wars Adventures client from 2014.

**This project is neither affiliated with nor supported by The Walt Disney Company or Daybreak Game Company, formerly 
Sony Online Entertainment.**

> **Note:** This is the game-server component only. All persistence (accounts, characters, catalog, etc.) is handled by 
> a separate backend service (a persistence API backed by its own databases) and a companion login server, which are 
> not included in this repository. The game server will not run as a complete, playable stack on its own.

# About
This is the **CWA Legacy** game server code, built on the open-source Oxide server for the 2014 Clone Wars Adventures client.

This source includes the game world's integration adapters for external persistence, portraits and card-game services. Those services, their implementations, deployment configuration, credentials and database migrations are not included.

# Building

Build the game server with `cargo build --locked`. Run its self-contained tests with `cargo test --locked`. A working deployment also requires separately configured external services; building this repository does not supply them. Optional service integrations require explicit configuration and contain no preset service addresses or credentials.

# License
This server is licensed under the GNU Affero General Public License v3. In particular, please note this section of the 
license:
> The GNU Affero General Public License is designed specifically to ensure that, in such cases, the modified source code 
> becomes available to the community. It requires the operator of a network server to provide the source code of the 
> modified version running there to the users of that server. Therefore, public use of a modified version, on a publicly 
> accessible server, gives the public access to the source code of the modified version.


<div align="center">
<pre>
██████╗ ██╗   ██╗███████╗████████╗ ██████╗██╗████████╗██╗   ██╗
██╔══██╗██║   ██║██╔════╝╚══██╔══╝██╔════╝██║╚══██╔══╝╚██╗ ██╔╝
██████╔╝██║   ██║███████╗   ██║   ██║     ██║   ██║    ╚████╔╝ 
██╔══██╗██║   ██║╚════██║   ██║   ██║     ██║   ██║     ╚██╔╝  
██║  ██║╚██████╔╝███████║   ██║   ╚██████╗██║   ██║      ██║   
╚═╝  ╚═╝ ╚═════╝ ╚══════╝   ╚═╝    ╚═════╝╚═╝   ╚═╝      ╚═╝   
</pre>
</div>

# RuneScape Compiler (runec)

`runec` compiles RuneScript (`.rs2`) for the server and ClientScript (`.cs2`)
for the client. GlobalScript (`.gs2`) holds code shared by both. LobbyScript
(`.ls2`) is compiled on its own for a lobby server. It also provides an editor
language server and a Rust library with ClientScript decompilation.

The examples assume `runec` is installed and on your `PATH`. Run commands from
your project's root directory and adjust the source, pack and output paths to
match your project.

## Contents

- [Project layout](https://github.com/RustCityRS/rs-compiler/wiki/Project-layout)
- [Compile server scripts](https://github.com/RustCityRS/rs-compiler/wiki/Compile-server-scripts)
- [Compile client scripts](https://github.com/RustCityRS/rs-compiler/wiki/Compile-client-scripts)
- [Compile lobby scripts](https://github.com/RustCityRS/rs-compiler/wiki/Compile-lobby-scripts)
- [Check server scripts](https://github.com/RustCityRS/rs-compiler/wiki/Check-server-scripts)
- [Hooks and client callbacks](https://github.com/RustCityRS/rs-compiler/wiki/Hooks-and-client-callbacks)
- [Editor setup](https://github.com/RustCityRS/rs-compiler/wiki/Editor-setup)
- [Rust integrations](https://github.com/RustCityRS/rs-compiler/wiki/Rust-integrations)
- [Super instructions](https://github.com/RustCityRS/rs-compiler/wiki/Super-Instructions)

## Fork
- https://github.com/neptune-ps/neptune
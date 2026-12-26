### PY-1: Importing does nothing

A module defines things when it is imported. It opens files, reads the environment and starts work only when it is called.

- Forbidden: a connection, a read of the environment or a file access at module level.

### PY-2: Typed data at the edges

Input from outside becomes a typed object once, where it enters. The rest of the code uses that object.

- Forbidden: a raw dictionary from outside that is passed through several layers.

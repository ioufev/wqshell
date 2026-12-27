# HTTP mapping

Edit the SSH host and set its HTTP alias to `dev`. Check the shared local HTTP port in forwarding settings. The default is 18080.

Create an HTTP mapping named `excalidraw` with destination `127.0.0.1:5000`. Start it and open `http://excalidraw.dev.localhost:18080`.

Use a distinct alias for each server. If you change the shared port, update any browser bookmarks.

[Forwarding issues](./forward-errors.md)

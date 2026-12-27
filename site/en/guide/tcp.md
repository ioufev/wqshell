# Local and remote TCP

For local forwarding, choose the SSH host that can reach the destination. Bind locally to `127.0.0.1:15432` and target `127.0.0.1:5432` on the server.

Start the rule. Point your database client at the local port 15432 and authenticate normally.

Remote forwarding reverses the listening side. Confirm the SSH server permits forwarding and check who can reach the remote listener.

[Forwarding issues](./forward-errors.md)

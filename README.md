# azemu

Run Azure services locally for development and tests, without an Azure login or subscription. Start with Blob, Queue and Table Storage in the embedded browser portal. You can use the same endpoints from your application.

## Try Storage without saving data

1. [Get the native package](backend/docs/distribution.md#get-the-package) for macOS, Linux (glibc, tested on Ubuntu 24.04) or Windows. Verify it, extract it and open a terminal in the folder containing the executable. For musl-based Linux, use [Docker Compose](backend/docs/distribution.md#docker-and-compose).
2. Run the command for your platform:

   | Terminal | Command |
   |---|---|
   | macOS / Linux | `./azemu start --portal --ephemeral` |
   | Windows PowerShell | `.\azemu.exe start --portal --ephemeral` |

3. Open the **fourth URL** printed in the terminal. The first three are API endpoints. Keep the terminal open.
4. Select **Blob Storage → Create container**, name it `demo-files` and upload a small text file. Open it to preview the contents.

This session chooses free ports. **Ctrl+C discards its data.** To keep data across restarts, [configure a persistent workspace](backend/docs/distribution.md#first-run).

## Connect an application

In the portal, open **Connections** and copy the Storage connection string into your application's local `AZURE_STORAGE_CONNECTION_STRING` setting. Use the current session's string: temporary ports can change on restart. Never use production secrets or data here.

## Other ways to start

- [Install for your user](backend/docs/distribution.md#install-azemu) or [use Docker Compose](backend/docs/distribution.md#docker-and-compose).
- [Run from source with sample data](backend/README.md#start-with-sample-data) to explore all three Storage services immediately.
- [Explore Cosmos DB or Service Bus](frontend/README.md) or [configure other services](backend/README.md), including App Configuration, Key Vault Secrets and local identity.

azemu implements a [tested subset of Azure behavior](backend/docs/roadmap.md), not a production service. [MIT license](LICENSE).

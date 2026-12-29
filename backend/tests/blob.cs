#:package Azure.Storage.Blobs@12.30.2
#:include StorageRetry.cs

using Azure.Storage.Blobs;
using System.Diagnostics;

const string key = "Eby8vdM02xNOcqFlqUwJPLlmEtlCDXJ1OUzFT50uSRZ6IFsuFq2UVErCz4I6tq/K1SZFPTOtr/KBHBeksoGMGw==";
var binary = Environment.GetEnvironmentVariable("AZEMU_BIN")
    ?? (OperatingSystem.IsWindows() ? "target/debug/azemu.exe" : "target/debug/azemu");
var data = Directory.CreateTempSubdirectory("azemu-");
try
{
    using var server = Process.Start(new ProcessStartInfo(Path.GetFullPath(binary))
    {
        ArgumentList = { "start", "--ephemeral", "--fail-blob", "4" },
        Environment = { ["TMPDIR"] = data.FullName, ["TEMP"] = data.FullName, ["TMP"] = data.FullName },
        UseShellExecute = false,
        RedirectStandardOutput = true
    }) ?? throw new InvalidOperationException("Could not start azemu.");

    try
    {
        var line = await server.StandardOutput.ReadLineAsync().WaitAsync(TimeSpan.FromSeconds(10));
        if (!Uri.TryCreate(line, UriKind.Absolute, out var endpoint) ||
            endpoint.Scheme != "http" || endpoint.Host != "127.0.0.1" ||
            endpoint.PathAndQuery != "/devstoreaccount1")
            throw new InvalidOperationException($"Unexpected emulator endpoint: {line}");

        var connection = $"DefaultEndpointsProtocol=http;AccountName=devstoreaccount1;AccountKey={key};BlobEndpoint={endpoint}";
        await StorageRetry.CheckAsync(() => new BlobClientOptions(),
            options => new BlobServiceClient(connection, options).GetBlobContainerClient("documents").CreateAsync());

        var service = new BlobServiceClient(connection);
        var container = service.GetBlobContainerClient("documents");
        var blob = container.GetBlobClient("hello.txt");
        var writes = await Task.WhenAll(new[] { "first", "second" }.Select(async text =>
        {
            var content = BinaryData.FromString(text);
            try
            {
                await blob.UploadAsync(content, overwrite: false);
                return content;
            }
            catch (Azure.RequestFailedException e) when (e.Status == 409) { return null; }
        }));
        var payload = writes.Single(value => value != null)!;

        var names = new List<string>();
        await foreach (var item in container.GetBlobsAsync())
            names.Add(item.Name);
        if (names.Count != 1 || names[0] != blob.Name)
            throw new InvalidDataException("Expected exactly hello.txt in the container.");

        var download = await blob.DownloadContentAsync();
        if (!download.Value.Content.ToArray().SequenceEqual(payload.ToArray()))
            throw new InvalidDataException("Downloaded bytes differ from the upload.");

        var replacement = BinaryData.FromString("replacement");
        await blob.UploadAsync(replacement, overwrite: true);
        await using (var input = await blob.OpenReadAsync())
        using (var output = new MemoryStream())
        {
            await input.CopyToAsync(output);
            if (!output.ToArray().SequenceEqual(replacement.ToArray()))
                throw new InvalidDataException("OpenReadAsync returned different bytes.");
        }

        await blob.DeleteAsync();
        if ((await blob.ExistsAsync()).Value)
            throw new InvalidDataException("Blob still exists after deletion.");
        await container.DeleteAsync();
        if ((await container.ExistsAsync()).Value)
            throw new InvalidDataException("Container still exists after deletion.");
    }
    finally
    {
        if (!server.HasExited)
            server.Kill();
        await server.WaitForExitAsync();
    }
}
finally
{
    data.Delete(recursive: true);
}
Console.WriteLine(".NET Blob SDK lifecycle, retry and concurrency passed");

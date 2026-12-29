using Azure.Core;
using Azure.Core.Pipeline;

sealed class StorageRetry : HttpPipelineSynchronousPolicy
{
    private readonly List<int> statuses = new();

    public override void OnReceivedResponse(HttpMessage message) => statuses.Add(message.Response.Status);

    public static async Task CheckAsync<T>(Func<T> options, Func<T, Task> create) where T : ClientOptions
    {
        async Task Expect(int retries, params int[] expected)
        {
            var trace = new StorageRetry();
            var config = options();
            config.Retry.MaxRetries = retries;
            config.Retry.Delay = TimeSpan.FromMilliseconds(10);
            config.AddPolicy(trace, HttpPipelinePosition.PerRetry);
            try
            {
                await create(config);
                if (expected[^1] == 503)
                    throw new InvalidDataException("Expected ServerBusy.");
            }
            catch (Azure.RequestFailedException e) when (e.Status == 503 && expected[^1] == 503) { }

            if (!trace.statuses.SequenceEqual(expected))
                throw new InvalidDataException($"Expected [{string.Join(",", expected)}], got [{string.Join(",", trace.statuses)}].");
        }

        await Expect(0, 503);
        await Expect(1, 503, 503);
        await Expect(1, 503, 201);
    }
}

using System.Buffers.Binary;
using System.Security.Cryptography;
using System.Text;

namespace Nex.Worker;

/// <summary>
/// Hash of code without comments and white space. nex compares it to find out what changed.
/// </summary>
internal sealed class Tokens : IDisposable
{
    private readonly IncrementalHash _hash = IncrementalHash.CreateHash(HashAlgorithmName.SHA256);

    public void Add(string token)
    {
        // The lengths keep `ab c` and `a bc` apart. Texts over several lines are the same with
        // both kinds of line ends, which Git may convert.
        var bytes = Encoding.UTF8.GetBytes(token.Replace("\r\n", "\n"));
        Span<byte> length = stackalloc byte[4];
        BinaryPrimitives.WriteInt32LittleEndian(length, bytes.Length);
        _hash.AppendData(length);
        _hash.AppendData(bytes);
    }

    public string Finish() => Convert.ToHexString(_hash.GetHashAndReset()).ToLowerInvariant();

    public void Dispose() => _hash.Dispose();
}

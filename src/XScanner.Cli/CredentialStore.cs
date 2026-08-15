using System.Security.Cryptography;
using System.Text;

namespace XScanner.Cli;

public static class CredentialStore
{
    private static string DirectoryPath => Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "XScanner", "credentials");

    public static void Save(string profile, string password)
    {
        if (!OperatingSystem.IsWindows()) throw new PlatformNotSupportedException("MVP secure credentials require Windows DPAPI.");
        Directory.CreateDirectory(DirectoryPath);
        var encrypted = ProtectedData.Protect(Encoding.UTF8.GetBytes(password), Encoding.UTF8.GetBytes(profile), DataProtectionScope.CurrentUser);
        File.WriteAllBytes(Path.Combine(DirectoryPath, SafeName(profile) + ".bin"), encrypted);
    }

    public static string? Read(string profile)
    {
        if (!OperatingSystem.IsWindows()) throw new PlatformNotSupportedException("MVP secure credentials require Windows DPAPI.");
        var path = Path.Combine(DirectoryPath, SafeName(profile) + ".bin");
        if (!File.Exists(path)) return null;
        var clear = ProtectedData.Unprotect(File.ReadAllBytes(path), Encoding.UTF8.GetBytes(profile), DataProtectionScope.CurrentUser);
        return Encoding.UTF8.GetString(clear);
    }

    private static string SafeName(string value) => Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(value)));
}

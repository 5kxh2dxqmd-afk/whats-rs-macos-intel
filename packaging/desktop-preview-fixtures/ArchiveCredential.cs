using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;
using Microsoft.Win32.SafeHandles;

// Matches desktop/src/archive/encryption.rs and the existing desktop smoke.
public static class PreviewSoakCredential
{
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, ExactSpelling = true, SetLastError = true)]
    private static extern SafeFileHandle CreateFileW(string path, uint access, uint share,
        IntPtr security, uint disposition, uint flags, IntPtr template);

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, ExactSpelling = true, SetLastError = true)]
    private static extern uint GetFinalPathNameByHandleW(SafeFileHandle handle,
        StringBuilder path, uint capacity, uint flags);

    [DllImport("advapi32.dll", CharSet = CharSet.Unicode, ExactSpelling = true, SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool CredDeleteW(string target, uint type, uint flags);

    private static string CanonicalDirectory(string path)
    {
        const uint ShareAll = 7, OpenExisting = 3, BackupSemantics = 0x02000000;
        using var directory = CreateFileW(path, 0, ShareAll, IntPtr.Zero, OpenExisting,
            BackupSemantics, IntPtr.Zero);
        if (directory.IsInvalid) throw new Win32Exception();
        var result = new StringBuilder(32768);
        uint size = GetFinalPathNameByHandleW(directory, result, (uint)result.Capacity, 0);
        if (size == 0) throw new Win32Exception();
        if (size >= result.Capacity) throw new InvalidOperationException("Archive path is too long.");
        return result.ToString();
    }

    public static string Target(string profile, string archiveDirectory)
    {
        string scope = CanonicalDirectory(profile) + @"\";
        string path = CanonicalDirectory(archiveDirectory);
        if (!path.StartsWith(scope, StringComparison.OrdinalIgnoreCase))
            throw new InvalidOperationException("Archive directory escaped the temporary profile.");
        string hash = Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(path))).ToLowerInvariant();
        return $"archive-{hash}.dev.whats-rs.preview";
    }

    public static void Remove(string target)
    {
        const uint GenericCredential = 1, NotFound = 1168;
        if (CredDeleteW(target, GenericCredential, 0)) return;
        int error = Marshal.GetLastWin32Error();
        if (error != NotFound) throw new Win32Exception(error);
    }
}

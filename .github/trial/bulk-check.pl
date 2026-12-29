#!/usr/bin/perl
# 読むだけ。gwt の #9705（置き場のフォルダーの状態をまとめて聞く）の効きを、
# gwt を動かさずに、この Mac の本物の作業フォルダーで比べる。何も書かない。
# 使い方: perl bulk-check.pl <作業フォルダーの1つ>
use strict; use warnings;
use Fcntl; use POSIX (); use Time::HiRes ();
$| = 1;
my $from = shift or die "作業フォルダーを1つ渡してください\n";
my @stores;
if (open my $git, '-|', 'git', '-C', $from, 'worktree', 'list', '--porcelain') {
    while (<$git>) { push @stores, "$1/.gwt/work/events" if /^worktree (.*)$/ }
    close $git;
}
@stores = grep { -d } @stores;
die "記録の置き場が見つかりません\n" unless @stores;
printf "%s  置き場 %d\n", POSIX::strftime('%H:%M:%S', localtime), scalar @stores;
print `sysctl kern.maxvnodes kern.num_vnodes 2>/dev/null`;

# getattrlistbulk(2) と、gwt が頼むのと同じ中身（名前、種類、時刻2つ、番号2つ）。
my $BULK = 461;
my $asked = pack 'SSLLLLL', 5, 0, 0x82000C0B, 0, 0, 0, 0;
sub in_one_go {
    my ($store, $each) = @_;
    sysopen my $folder, $store, O_RDONLY or return;
    my ($seen, $answer) = (0, "\0" x 65536);
    while (1) {
        my $count = syscall $BULK, fileno $folder, $asked, $answer, 65536, 0;
        return if $count < 0;
        last if !$count;
        $seen += $count;
        $each->($answer, $count) if $each;
    }
    return $seen;
}
sub one_by_one {
    my ($store) = @_;
    opendir my $folder, $store or return;
    my $seen = 0;
    for (readdir $folder) { next if $_ eq '.' || $_ eq '..'; $seen++ if lstat "$store/$_" }
    return $seen;
}
sub measured {
    my ($name, $ask) = @_;
    my ($began, @before) = (Time::HiRes::time, times);
    my ($seen, $none) = (0, 0);
    for (@stores) { my $count = $ask->($_); defined $count ? ($seen += $count) : $none++ }
    my @after = times;
    printf "%s  %-10s 数 %d  答え無し %d  時間 %.2f秒  CPU %.2f秒（うち OS の中 %.2f秒）\n",
        POSIX::strftime('%H:%M:%S', localtime), $name, $seen, $none, Time::HiRes::time - $began,
        $after[0] - $before[0] + $after[1] - $before[1], $after[1] - $before[1];
}
# 順番の影響が片方に寄らないように、入れ替えて流す。
measured('まとめて', \&in_one_go);
measured('1つずつ', \&one_by_one);
measured('1つずつ', \&one_by_one);
measured('まとめて', \&in_one_go);

# 2つの答えが同じか（置き場ごとに、番号と時刻の秒まで）。
my ($same, $other) = (0, 0);
for my $store (@stores) {
    in_one_go($store, sub {
        my ($answer, $count) = @_;
        my $at = 0;
        for (1 .. $count) {
            my $length = unpack 'L', substr $answer, $at, 4;
            my $entry = substr $answer, $at, $length;
            $at += $length;
            my ($offset, $size, $device, $kind, $modified, undef, $changed, undef, $inode)
                = unpack 'lLlLqqqqQ', substr $entry, 24;
            my $name = substr $entry, 24 + $offset, $size - 1;
            my @one = lstat "$store/$name";
            @one && $one[1] == $inode && $one[9] == $modified && $one[10] == $changed ? $same++ : $other++;
        }
    });
}
printf "%s  同じ答え %d  違う答え %d\n", POSIX::strftime('%H:%M:%S', localtime), $same, $other;

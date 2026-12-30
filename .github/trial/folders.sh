# The same folders as the test makes, before the long build.
export EVENTS=/tmp/events; git --version
mkdir -p home/work seed/.gwt/work; cp -R "$EVENTS" seed/.gwt/work/events
(cd seed; git init -q -b develop; git add -A; git -c user.name=a -c user.email=a@b.invalid commit -qm one)
git clone -q --bare seed home/gwt.git
cd home/gwt.git; git config remote.origin.fetch '+refs/heads/*:refs/remotes/origin/*'; git fetch -q
git worktree add -q ../develop develop
for n in 00 01 02; do git worktree add -q --no-track -b work/old-$n ../work/old-$n origin/develop; done

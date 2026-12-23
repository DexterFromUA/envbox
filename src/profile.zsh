# This is the new profile's ~/.zshrc, not the host user's ~/.zshrc.
# Rebuild PATH even if /etc/zshenv changed it during startup.
export PATH="$ENVBOX_PROFILE_BIN:$ENVBOX_BREW_PREFIX/bin:$ENVBOX_BREW_PREFIX/sbin:/usr/bin:/bin:/usr/sbin:/sbin"
export HISTFILE="$HOME/.zsh_history"
HISTSIZE=10000
SAVEHIST=10000
setopt APPEND_HISTORY
setopt HIST_IGNORE_DUPS
PROMPT="%F{cyan}[envbox:$ENVBOX_ACTIVE]%f %~ %# "

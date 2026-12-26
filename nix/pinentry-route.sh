ai_dev=$1
stock=$2
shift 2
if [ -z "${INSIDE_EMACS-}" ]; then
  case "${PINENTRY_USER_DATA-}" in
    ai-dev:*) exec "$ai_dev" pinentry --otherwise "$stock" "$@" ;;
  esac
fi
exec "$stock" "$@"

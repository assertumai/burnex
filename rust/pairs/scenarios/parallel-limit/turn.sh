# Мест два: работа видит не больше двух занятых мест, и первые две обязаны встретиться.
mkdir "$HOME/on-$1"
touch "$HOME/came-$1"
until [ "$(ls "$HOME" | grep -c "^came-")" -ge 2 ]; do sleep 0.05; done
[ "$(ls "$HOME" | grep -c "^on-")" -le 2 ] || { echo "мест занято больше двух"; exit 1; }
sleep 0.2
[ "$(ls "$HOME" | grep -c "^on-")" -le 2 ] || { echo "мест занято больше двух"; exit 1; }
rmdir "$HOME/on-$1"

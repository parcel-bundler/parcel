import style from './style.css' with {type: 'url'};
import browserStyle from './style.css' with {type: 'url', env: 'browser'};
import icon from './icon.png' with {type: 'url'};
import browserIcon from './icon.png' with {type: 'url', env: 'browser'};
import data from 'url:./data.txt' with {type: 'url'};
import browserData from 'url:./data.txt' with {type: 'url', env: 'browser'};

output = style === browserStyle && icon === browserIcon && data === browserData;

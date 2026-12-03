// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;

/// @title SimpleVault
/// @notice Minimal standalone ERC-4626-style tokenized vault for Scribe calibration.
/// All conversions round down (against the user) to protect vault solvency.
contract SimpleVault {
    uint256 public totalAssets;
    uint256 public totalShares;

    mapping(address => uint256) public shareBalance;
    mapping(address => uint256) public assetBalance;

    function fund(address user, uint256 amount) external {
        require(amount > 0, "ZERO_FUND");
        assetBalance[user] += amount;
    }

    function convertToShares(uint256 assets) public view returns (uint256) {
        if (totalShares == 0) {
            return assets;
        }
        require(totalAssets > 0, "VAULT_EMPTY");
        return (assets * totalShares) / totalAssets;
    }

    function convertToAssets(uint256 shares) public view returns (uint256) {
        require(totalShares > 0, "NO_SHARES");
        return (shares * totalAssets) / totalShares;
    }

    function deposit(uint256 assets) external returns (uint256 shares) {
        require(assets > 0, "ZERO_ASSETS");
        require(assetBalance[msg.sender] >= assets, "INSUFFICIENT_ASSETS");
        shares = convertToShares(assets);
        require(shares > 0, "ZERO_SHARES");

        assetBalance[msg.sender] -= assets;
        totalAssets += assets;
        shareBalance[msg.sender] += shares;
        totalShares += shares;
    }

    function redeem(uint256 shares) external returns (uint256 assetsOut) {
        require(shares > 0, "ZERO_SHARES");
        require(shareBalance[msg.sender] >= shares, "INSUFFICIENT_SHARES");
        assetsOut = convertToAssets(shares);
        require(assetsOut <= totalAssets, "INSUFFICIENT_VAULT_ASSETS");

        shareBalance[msg.sender] -= shares;
        totalShares -= shares;
        totalAssets -= assetsOut;
        assetBalance[msg.sender] += assetsOut;
    }

    function donate(uint256 assets) external {
        require(assets > 0, "ZERO_ASSETS");
        require(assetBalance[msg.sender] >= assets, "INSUFFICIENT_ASSETS");

        assetBalance[msg.sender] -= assets;
        totalAssets += assets;
    }

    function isSolvent() external view returns (bool) {
        return totalShares <= totalAssets;
    }
}
